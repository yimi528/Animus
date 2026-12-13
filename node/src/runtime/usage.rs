use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, OwnedMutexGuard};

use crate::storage::StoreHandle;

/// All rates are integer nanodollars per token (USD per million × 1000).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rates {
    pub input: u64,
    pub cached: u64,
    pub output: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelPolicy {
    pub background: String,
    pub fallback: String,
    pub rates: BTreeMap<String, Rates>,
    pub monthly_budget_nanos: u64,
    pub monthly_tokens: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TokenCounts {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub input_tokens_details: Option<Cached>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Cached {
    pub cached_tokens: Option<u64>,
}

pub struct Usage {
    pub requested: String,
    pub model: String,
    pub input: Option<u64>,
    pub cached: Option<u64>,
    pub output: Option<u64>,
    pub cost_nanos: Option<u64>,
}

#[derive(Serialize, Debug)]
pub struct Totals {
    pub model: String,
    pub calls: u64,
    pub redirected: u64,
    pub input: u64,
    pub cached: u64,
    pub output: u64,
    pub cost_nanos: u64,
    pub unreported: u64,
    pub unpriced: u64,
    #[serde(skip)]
    pub(crate) outstanding: [u64; 3],
}

impl Rates {
    fn cost(&self, input: u64, cached: u64, output: u64) -> u64 {
        let cost = (u128::from(input.saturating_sub(cached)) * u128::from(self.input))
            .saturating_add(u128::from(cached) * u128::from(self.cached))
            .saturating_add(u128::from(output) * u128::from(self.output));
        cost.min(i64::MAX as u128) as u64
    }
}

impl ModelPolicy {
    // Keep prices recorded at call time. Supplement previously unpriced rows
    // with the current tariff, without rewriting any historical usage.
    pub async fn totals(&self, store: &StoreHandle) -> Result<Vec<Totals>, String> {
        let mut rows = store.usage(None).await.map_err(|e| e.to_string())?;
        for row in &mut rows {
            if let Some(rate) = self.rates.get(&row.model) {
                let [input, cached, output] = row.outstanding;
                row.cost_nanos = row.cost_nanos.saturating_add(rate.cost(input, cached, output));
                row.unpriced = row.unreported;
            }
        }
        Ok(rows)
    }
}

#[derive(Clone)]
pub(super) struct Meter {
    pub policy: ModelPolicy,
    pub store: StoreHandle,
    pub gate: Arc<Mutex<()>>,
}

impl Meter {
    // When a limit is configured, serialize the check through the final usage
    // record across chat, compact, dreaming, conflict resolution and guards.
    pub async fn enter(&self) -> Result<Option<OwnedMutexGuard<()>>, String> {
        if self.policy.monthly_tokens == 0 && self.policy.monthly_budget_nanos == 0 {
            return Ok(None);
        }
        let lock = self.gate.clone().lock_owned().await;
        let rows = self.policy.totals(&self.store).await?;
        let mut spent = 0u64;
        let mut tokens = 0u64;
        for row in rows {
            if row.unreported > 0 || (self.policy.monthly_budget_nanos > 0 && row.unpriced > 0) {
                return Err(
                    "Monthly usage incomplete. Review usage before enabling a budget.".into(),
                );
            }
            spent = spent.saturating_add(row.cost_nanos);
            tokens = tokens.saturating_add(row.input).saturating_add(row.output);
        }
        if (self.policy.monthly_tokens > 0 && tokens >= self.policy.monthly_tokens)
            || (self.policy.monthly_budget_nanos > 0 && spent >= self.policy.monthly_budget_nanos)
        {
            return Err("Monthly model budget reached".into());
        }
        Ok(Some(lock))
    }

    pub async fn record(
        &self,
        requested: &str,
        model: &str,
        usage: Option<TokenCounts>,
    ) -> Result<(), String> {
        let rate = self.policy.rates.get(model);
        let mut row = Usage {
            requested: requested.to_owned(),
            model: model.to_owned(),
            input: None,
            cached: None,
            output: None,
            cost_nanos: None,
        };
        if let Some(tokens) = usage {
            let cached = tokens
                .input_tokens_details
                .and_then(|d| d.cached_tokens)
                .unwrap_or(0)
                .min(tokens.input_tokens);
            row.input = Some(tokens.input_tokens);
            row.cached = Some(cached);
            row.output = Some(tokens.output_tokens);
            if let Some(r) = rate {
                row.cost_nanos = Some(r.cost(tokens.input_tokens, cached, tokens.output_tokens));
            }
        }
        self.store
            .usage(Some(row))
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{DataPaths, LocalVault, SqliteStore, VaultUnlockMode};
    use std::sync::RwLock;
    use uuid::Uuid;

    fn test_store() -> (std::path::PathBuf, StoreHandle) {
        let root = std::env::temp_dir().join(format!("animus-usage-test-{}", Uuid::new_v4()));
        let paths = DataPaths::from_root(root.clone());
        paths.ensure_dirs().unwrap();
        let vault = LocalVault::unlock_or_init(
            &root.join("vault.enc"),
            VaultUnlockMode::KeyFile(root.join("vault.key")),
        )
        .unwrap();
        let db_key = vault.db_key();
        let store =
            SqliteStore::open_encrypted(&paths.ledger_db, db_key, Arc::new(RwLock::new(vault)))
                .unwrap();
        (root, StoreHandle::spawn(store))
    }

    #[tokio::test]
    async fn cached_pricing_retroactive_pricing_and_budget_enforcement() {
        let (root, store) = test_store();
        let gate = Arc::new(Mutex::new(()));

        // First call recorded without rates.
        let unpriced_meter = Meter {
            policy: ModelPolicy::default(),
            store: store.clone(),
            gate: gate.clone(),
        };
        unpriced_meter
            .record(
                "gpt-5",
                "gpt-5-mini",
                Some(TokenCounts {
                    input_tokens: 1_000,
                    output_tokens: 500,
                    input_tokens_details: Some(Cached {
                        cached_tokens: Some(400),
                    }),
                }),
            )
            .await
            .unwrap();

        let mut policy = ModelPolicy::default();
        policy.rates.insert(
            "gpt-5-mini".into(),
            Rates {
                input: 1_000,
                cached: 100,
                output: 2_000,
            },
        );
        // Retroactive calculation: (1000-400)*1000 + 400*100 + 500*2000 = 600_000 + 40_000 + 1_000_000 = 1_640_000
        let totals = policy.totals(&store).await.unwrap();
        assert_eq!(totals.len(), 1);
        assert_eq!(totals[0].redirected, 1);
        assert_eq!(totals[0].cost_nanos, 1_640_000);
        assert_eq!(totals[0].unpriced, 0);

        // Enforce budget limit below spent cost.
        policy.monthly_budget_nanos = 1_000_000;
        let metered = Meter {
            policy,
            store: store.clone(),
            gate,
        };
        assert!(metered.enter().await.is_err());

        let _ = std::fs::remove_dir_all(root);
    }
}
