package br.com.kobbo.search.ui

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.ExperimentalTextApi
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontVariation
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp
import br.com.kobbo.search.R

// Cores do guia da marca (Design System "Kobbo"), com o azul mais vivo do layout novo do app
private val Blue = Color(0xFF1F5EFF)
private val BlueDark = Color(0xFF7B9BFF)
private val Ink = Color(0xFF12151C)

private val Light = lightColorScheme(
    primary = Blue,
    onPrimary = Color.White,
    primaryContainer = Color(0xFFE7EEFF),
    onPrimaryContainer = Color(0xFF1240B8),
    background = Color(0xFFF8F9FC),
    onBackground = Ink,
    surface = Color(0xFFF8F9FC),
    onSurface = Ink,
    surfaceContainerLowest = Color.White,
    surfaceContainerLow = Color.White,
    surfaceContainer = Color.White,
    surfaceContainerHigh = Color(0xFFECEEF3),
    surfaceContainerHighest = Color(0xFFE4E6EC),
    onSurfaceVariant = Color(0xFF5B6170),
    outline = Color(0xFFD5D8E0),
    outlineVariant = Color(0xFFE4E6EC),
    secondaryContainer = Color(0xFFE7EEFF),
    onSecondaryContainer = Color(0xFF1240B8),
)

private val Dark = darkColorScheme(
    primary = BlueDark,
    onPrimary = Color(0xFF0B1240),
    primaryContainer = Color(0xFF26337A),
    onPrimaryContainer = Color(0xFFDDE3FF),
    background = Color(0xFF0E1014),
    onBackground = Color(0xFFE9EBF1),
    surface = Color(0xFF0E1014),
    onSurface = Color(0xFFE9EBF1),
    surfaceContainerLowest = Color(0xFF0A0C10),
    surfaceContainerLow = Color(0xFF16181F),
    surfaceContainer = Color(0xFF16181F),
    surfaceContainerHigh = Color(0xFF1E212A),
    surfaceContainerHighest = Color(0xFF262A34),
    onSurfaceVariant = Color(0xFF9AA0AC),
    outline = Color(0xFF353A46),
    outlineVariant = Color(0xFF262A34),
    secondaryContainer = Color(0xFF26337A),
    onSecondaryContainer = Color(0xFFDDE3FF),
)

@OptIn(ExperimentalTextApi::class)
private fun variable(res: Int, w: Int) =
    Font(res, FontWeight(w), variationSettings = FontVariation.Settings(FontVariation.weight(w)))

val Inter = FontFamily(
    variable(R.font.inter, 400),
    variable(R.font.inter, 500),
    variable(R.font.inter, 600),
    variable(R.font.inter, 700),
)

val SpaceGrotesk = FontFamily(
    variable(R.font.space_grotesk, 500),
    variable(R.font.space_grotesk, 600),
    variable(R.font.space_grotesk, 700),
)

private val base = Typography()
private val KobboType = Typography(
    displaySmall = base.displaySmall.copy(fontFamily = SpaceGrotesk, fontWeight = FontWeight.SemiBold),
    headlineMedium = base.headlineMedium.copy(fontFamily = SpaceGrotesk, fontWeight = FontWeight.SemiBold, letterSpacing = (-0.3).sp),
    headlineSmall = base.headlineSmall.copy(fontFamily = SpaceGrotesk, fontWeight = FontWeight.SemiBold),
    titleLarge = base.titleLarge.copy(fontFamily = SpaceGrotesk, fontWeight = FontWeight.SemiBold),
    titleMedium = base.titleMedium.copy(fontFamily = Inter, fontWeight = FontWeight.SemiBold),
    titleSmall = base.titleSmall.copy(fontFamily = Inter, fontWeight = FontWeight.SemiBold),
    // sem o espaçamento extra entre letras do Material (o Inter já é aberto)
    bodyLarge = base.bodyLarge.copy(fontFamily = Inter, letterSpacing = 0.sp),
    bodyMedium = base.bodyMedium.copy(fontFamily = Inter, lineHeight = 20.sp, letterSpacing = 0.sp),
    bodySmall = base.bodySmall.copy(fontFamily = Inter, letterSpacing = 0.sp),
    labelLarge = base.labelLarge.copy(fontFamily = Inter, fontWeight = FontWeight.Medium, letterSpacing = 0.sp),
    labelMedium = base.labelMedium.copy(fontFamily = Inter, fontWeight = FontWeight.Medium, letterSpacing = 0.sp),
    labelSmall = base.labelSmall.copy(fontFamily = Inter, fontWeight = FontWeight.SemiBold, letterSpacing = 0.8.sp),
)

val LabelCaps = TextStyle(fontFamily = Inter, fontWeight = FontWeight.SemiBold, fontSize = 11.sp, letterSpacing = 1.sp)

@Composable
fun KobboTheme(dark: Boolean = isSystemInDarkTheme(), content: @Composable () -> Unit) {
    MaterialTheme(colorScheme = if (dark) Dark else Light, typography = KobboType, content = content)
}
