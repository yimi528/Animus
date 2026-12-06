package dev.animus.android.ui

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color

object AnimusPalette {
    val Bg = Color(0xFF121519)
    val Surface = Color(0xFF1A1E24)
    val SurfaceElevated = Color(0xFF222831)
    val Border = Color(0xFF2D3440)
    val TextPrimary = Color(0xFFE8ECF2)
    val TextSecondary = Color(0xFF9AA4B2)
    val Accent = Color(0xFF4FD1A5)
    val AccentMuted = Color(0xFF1E3A34)
    val UserBubble = Color(0xFF22303C)
    val Danger = Color(0xFFE06C75)
}

private val AnimusDarkScheme = darkColorScheme(
    primary = AnimusPalette.Accent,
    onPrimary = AnimusPalette.Bg,
    background = AnimusPalette.Bg,
    onBackground = AnimusPalette.TextPrimary,
    surface = AnimusPalette.Surface,
    onSurface = AnimusPalette.TextPrimary,
    surfaceVariant = AnimusPalette.SurfaceElevated,
    onSurfaceVariant = AnimusPalette.TextSecondary,
    outline = AnimusPalette.Border,
    error = AnimusPalette.Danger,
)

@Composable
fun AnimusTheme(content: @Composable () -> Unit) {
    MaterialTheme(
        colorScheme = AnimusDarkScheme,
        content = content,
    )
}
