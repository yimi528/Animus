const api = window.animus;
const get = id => document.getElementById(id);
const character = get("character"), experience = get("experience"), messages = get("messages");
const status = get("status"), input = get("input");
let reply;

function busy(value) {
  get("reload").disabled = value;
  character.disabled = value || !character.length;
  experience.disabled = value || !experience.length;
  input.disabled = get("send").disabled = value || !character.value;
}
async function run(action) {
  busy(true);
  status.textContent = "";
  try { await action(); }
  catch (error) { status.textContent = error.message; }
  finally { busy(false); }
}

function message(who, text) {
  const row = document.createElement("article");
  const name = document.createElement("strong"), body = document.createElement("p");
  name.textContent = who;
  body.textContent = text;
  row.append(name, body);
  messages.append(row);
  messages.scrollTop = messages.scrollHeight;
  return body;
}
function roleName() { return character.selectedOptions[0]?.textContent || "角色"; }

async function loadHistory() {
  messages.replaceChildren();
  if (!experience.value) return;
  const { events } = await api.history(character.value, experience.value);
  for (const { payload } of events) {
    if (payload.type === "input_recorded" && payload.origin === "user_client") message("你", payload.content);
    if (payload.type === "agent_step_completed") {
      for (const output of payload.outputs) if (output.type === "message") message(roleName(), output.text);
    }
  }
}
async function listExperiences() {
  experience.replaceChildren(new Option("最近对话", ""));
  if (!character.value) return;
  for (const entry of await api.experiences(character.value)) {
    experience.add(new Option(entry.title || entry.experience_id, entry.experience_id));
  }
  if (experience.options.length > 1) experience.selectedIndex = 1;
}
async function selectCharacter() {
  messages.replaceChildren();
  await listExperiences();
  await loadHistory();
}
async function connect() {
  const previous = character.value;
  character.replaceChildren();
  experience.replaceChildren();
  messages.replaceChildren();
  try {
    for (const entry of await api.characters()) character.add(new Option(entry.display_name, entry.character_id));
  } catch (error) {
    throw new Error("连接失败。请确认本机节点已在 127.0.0.1:8787 启动。" + error.message);
  }
  if (!character.length) { status.textContent = "节点已连接。请先在节点上创建角色。"; return; }
  if ([...character.options].some(item => item.value === previous)) character.value = previous;
  await selectCharacter();
}
api.onDelta(text => {
  if (reply) { reply.append(document.createTextNode(text)); messages.scrollTop = messages.scrollHeight; }
});
get("reload").onclick = () => run(connect);
character.onchange = () => run(selectCharacter);
experience.onchange = () => run(loadHistory);
document.querySelector("form").onsubmit = event => {
  event.preventDefault();
  const text = input.value.trim();
  if (!text || input.disabled) return;
  run(async () => {
    message("你", text);
    input.value = "";
    reply = message(roleName(), "");
    status.textContent = "等待角色回复…";
    try {
      const final = await api.send(character.value, text);
      if (final) reply.textContent = final;
      status.textContent = "";
    } finally { reply = undefined; }
    await listExperiences();
    await loadHistory();
  });
};
run(connect);
