package br.com.kobbo.search.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowForward
import androidx.compose.material.icons.filled.AcUnit
import androidx.compose.material.icons.filled.AutoAwesome
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Cloud
import androidx.compose.material.icons.filled.FlashOn
import androidx.compose.material.icons.filled.History
import androidx.compose.material.icons.filled.NightsStay
import androidx.compose.material.icons.filled.Person
import androidx.compose.material.icons.filled.WaterDrop
import androidx.compose.material.icons.filled.WbCloudy
import androidx.compose.material.icons.filled.WbSunny
import androidx.compose.material.icons.outlined.AccountBalance
import androidx.compose.material.icons.outlined.AutoStories
import androidx.compose.material.icons.outlined.Explore
import androidx.compose.material.icons.outlined.Flight
import androidx.compose.material.icons.outlined.Home
import androidx.compose.material.icons.outlined.Laptop
import androidx.compose.material.icons.outlined.Lightbulb
import androidx.compose.material.icons.outlined.Movie
import androidx.compose.material.icons.outlined.MusicNote
import androidx.compose.material.icons.outlined.Newspaper
import androidx.compose.material.icons.outlined.Park
import androidx.compose.material.icons.outlined.Restaurant
import androidx.compose.material.icons.outlined.School
import androidx.compose.material.icons.outlined.SportsSoccer
import androidx.compose.material.icons.automirrored.outlined.TrendingUp
import androidx.compose.material.icons.outlined.WorkOutline
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.foundation.text.KeyboardOptions
import br.com.kobbo.search.R
import br.com.kobbo.search.data.AccountUser
import br.com.kobbo.search.data.Profile
import br.com.kobbo.search.data.Recent
import br.com.kobbo.search.data.Theme
import br.com.kobbo.search.data.WeatherNow
import coil.compose.AsyncImage
import coil.request.ImageRequest
import java.util.Calendar

/** Atalhos da fileira abaixo da busca: filtros que o backend já entende. */
enum class QuickFilter(val label: String, val icon: ImageVector, val site: String? = null, val period: String? = null) {
    News("Notícias", Icons.Outlined.Newspaper, period = "semana"),
    Gov("Governo", Icons.Outlined.AccountBalance, site = "gov.br"),
    Wiki("Wikipédia", Icons.Outlined.AutoStories, site = "pt.wikipedia.org"),
}

/** Fotos: Unsplash (licença livre, sem atribuição obrigatória). O servidor pode trocar a lista. */
private fun unsplash(id: String) = "https://images.unsplash.com/photo-$id?auto=format&fit=crop&w=480&q=70"

val DEFAULT_THEMES = listOf(
    Theme("Viagens", "destinos de viagem no Brasil", "travel", unsplash("1506905925346-21bda4d32df4")),
    Theme("Receitas", "receitas fáceis", "food", unsplash("1504674900247-0877df9cc836")),
    Theme("Tecnologia", "notícias de tecnologia", "tech", unsplash("1517336714731-489689fd1ca8")),
    Theme("Filmes", "filmes em cartaz", "movies", unsplash("1489599849927-2ee91cede3ba")),
    Theme("Aprender", "cursos gratuitos online", "learn", unsplash("1497633762265-9d179a990aa6")),
    Theme("Trabalho", "vagas de emprego", "work", unsplash("1497366216548-37526070297c")),
    Theme("Música", "lançamentos da música brasileira", "music", unsplash("1511379938547-c1f69419868d")),
    Theme("Natureza", "parques nacionais do Brasil", "nature", unsplash("1441974231531-c6227db76b6e")),
    Theme("Casa", "ideias de decoração", "home", unsplash("1484154218962-a197022b5858")),
)

private fun themeIcon(key: String): ImageVector = when (key) {
    "travel" -> Icons.Outlined.Flight
    "food" -> Icons.Outlined.Restaurant
    "tech" -> Icons.Outlined.Laptop
    "movies" -> Icons.Outlined.Movie
    "learn" -> Icons.Outlined.School
    "work" -> Icons.Outlined.WorkOutline
    "music" -> Icons.Outlined.MusicNote
    "nature" -> Icons.Outlined.Park
    "home" -> Icons.Outlined.Home
    "sports" -> Icons.Outlined.SportsSoccer
    "news" -> Icons.Outlined.Newspaper
    else -> Icons.Outlined.Explore
}

/** Cor de fundo do card quando a foto não carrega. */
private fun themeTint(key: String): Color = when (key) {
    "travel", "nature" -> Color(0xFF5B9BD5)
    "food" -> Color(0xFFE8A04C)
    "tech", "work" -> Color(0xFF6B7A99)
    "movies" -> Color(0xFFC0504D)
    "learn" -> Color(0xFF8A9A5B)
    "music" -> Color(0xFF9B6BCF)
    else -> Color(0xFF1F5EFF)
}

private val CardShape = RoundedCornerShape(16.dp)

@Composable
private fun cardColor() = MaterialTheme.colorScheme.surfaceContainerLowest

/** Card branco com sombra suave, como no layout. */
@Composable
private fun SoftCard(modifier: Modifier = Modifier, onClick: (() -> Unit)? = null, content: @Composable BoxScope.() -> Unit) {
    Surface(
        shape = CardShape,
        color = cardColor(),
        shadowElevation = 2.dp,
        modifier = modifier.then(if (onClick != null) Modifier.clip(CardShape).clickable(onClick = onClick) else Modifier),
    ) {
        Box(content = content)
    }
}

// ---------------- cabeçalho ----------------

@Composable
fun HomeHeader(name: String, signedIn: Boolean, onAvatar: () -> Unit) {
    Row(Modifier.fillMaxWidth().padding(top = 10.dp), verticalAlignment = Alignment.CenterVertically) {
        BrandMark(34.dp)
        Spacer(Modifier.width(10.dp))
        Text(
            "Kobbo",
            style = MaterialTheme.typography.headlineMedium.copy(fontSize = 22.sp, fontWeight = FontWeight.Bold),
            color = MaterialTheme.colorScheme.onSurface,
            modifier = Modifier.weight(1f),
        )
        Avatar(name, signedIn, onAvatar)
    }
}

/** Símbolo branco no quadrado azul. */
@Composable
fun BrandMark(size: androidx.compose.ui.unit.Dp) {
    Box(
        Modifier.size(size).clip(RoundedCornerShape(size * 0.27f)).background(MaterialTheme.colorScheme.primary),
        contentAlignment = Alignment.Center,
    ) {
        Image(painterResource(R.drawable.ic_mark_white), null, Modifier.size(size * 0.72f))
    }
}

@Composable
private fun Avatar(name: String, signedIn: Boolean, onClick: () -> Unit) {
    val initials = Profile.initials(name)
    // com a Conta Kobbo o avatar fica cheio (cor da marca); sem conta, contornado
    val bg = if (signedIn) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.primaryContainer
    val fg = if (signedIn) MaterialTheme.colorScheme.onPrimary else MaterialTheme.colorScheme.onPrimaryContainer
    Box(
        Modifier
            .size(38.dp)
            .border(1.5.dp, MaterialTheme.colorScheme.primary, CircleShape)
            .padding(3.dp)
            .clip(CircleShape)
            .background(bg)
            .clickable(onClickLabel = "Sua conta", onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        if (initials.isEmpty()) {
            Icon(Icons.Default.Person, "Sua conta", Modifier.size(18.dp), tint = fg)
        } else {
            Text(initials, style = MaterialTheme.typography.titleSmall.copy(fontSize = 13.sp), color = fg)
        }
    }
}

@Composable
fun Greeting(name: String) {
    val first = Profile.firstName(name)
    Text(
        if (first.isEmpty()) "Olá!" else "Olá, $first",
        style = MaterialTheme.typography.displaySmall.copy(fontWeight = FontWeight.Bold, fontSize = 26.sp, lineHeight = 32.sp, letterSpacing = (-0.3).sp),
        color = MaterialTheme.colorScheme.onSurface,
        modifier = Modifier.padding(top = 20.dp),
    )
    Text(
        "Pesquise, descubra e pergunte em um só lugar.",
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.padding(top = 2.dp, bottom = 16.dp),
    )
}

// ---------------- tela inicial ----------------

@Composable
fun HomeContent(
    state: UiState,
    askEnabled: Boolean,
    ask: Boolean,
    filter: QuickFilter?,
    onToggleAsk: () -> Unit,
    onFilter: (QuickFilter) -> Unit,
    onTryAi: () -> Unit,
    onSearch: (String) -> Unit,
    onWeather: () -> Unit,
    onOpenBot: () -> Unit,
) {
    Column(Modifier.fillMaxWidth()) {
        // atalhos
        Row(
            Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(top = 16.dp, bottom = 6.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            if (askEnabled) Tile("Modo IA", Icons.Filled.AutoAwesome, ask, onToggleAsk)
            QuickFilter.entries.forEach { f -> Tile(f.label, f.icon, filter == f) { onFilter(f) } }
        }

        if (askEnabled) {
            Spacer(Modifier.height(14.dp))
            AiPromoCard(onTryAi)
        }

        // cards de informação: todos com a altura do mais alto (cresce com a fonte do sistema)
        Row(
            Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).height(IntrinsicSize.Min)
                .padding(top = 14.dp, bottom = 6.dp),
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            WeatherCard(state.weather, state.weatherLoading, state.weatherAllowed, onWeather)
            val last = state.recents.firstOrNull()
            if (last != null) {
                InfoCard("Continuar", Icons.Default.History, onClick = { onSearch(last.q) }) {
                    Text(last.q, style = MaterialTheme.typography.bodyMedium, maxLines = 2, overflow = TextOverflow.Ellipsis)
                }
            } else {
                InfoCard("Dica", Icons.Outlined.Lightbulb, onClick = { onSearch("\"pão de queijo\" receita") }) {
                    Text("Aspas acham a frase exata", style = MaterialTheme.typography.bodySmall, maxLines = 2)
                }
            }
            val top = state.home?.top.orEmpty()
            if (top.isNotEmpty()) {
                InfoCard("Em alta", Icons.AutoMirrored.Outlined.TrendingUp, onClick = { onSearch(top[0]) }) {
                    top.take(2).forEach {
                        Text(it, style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                }
            }
        }

        // temas
        val themes = state.home?.themes?.takeIf { it.isNotEmpty() } ?: DEFAULT_THEMES
        var all by rememberSaveable { mutableStateOf(false) }
        Row(Modifier.fillMaxWidth().padding(top = 18.dp, bottom = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            Text("Explorar por tema", style = MaterialTheme.typography.titleMedium.copy(fontSize = 16.sp), modifier = Modifier.weight(1f))
            if (themes.size > 6) {
                TextButton(onClick = { all = !all }, contentPadding = PaddingValues(horizontal = 4.dp)) {
                    Text(if (all) "Ver menos" else "Ver mais", style = MaterialTheme.typography.labelLarge)
                    Spacer(Modifier.width(4.dp))
                    Icon(Icons.AutoMirrored.Filled.ArrowForward, null, Modifier.size(16.dp).rotate(if (all) -90f else 0f))
                }
            }
        }
        (if (all) themes else themes.take(6)).chunked(3).forEach { row ->
            Row(Modifier.fillMaxWidth().padding(bottom = 10.dp), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                row.forEach { t -> ThemeCard(t, Modifier.weight(1f)) { onSearch(t.query) } }
                repeat(3 - row.size) { Spacer(Modifier.weight(1f)) }
            }
        }

        Spacer(Modifier.height(20.dp))
        val foot = state.homeError ?: state.home?.let { "${fmtInt(it.docs)} páginas no índice do Kobbo" }
        if (foot != null) {
            Text(
                foot,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                textAlign = TextAlign.Center,
                modifier = Modifier.fillMaxWidth(),
            )
        }
        TextButton(onClick = onOpenBot, modifier = Modifier.align(Alignment.CenterHorizontally)) {
            Text("Sobre o robô do Kobbo", style = MaterialTheme.typography.bodySmall)
        }
        Spacer(Modifier.height(16.dp))
    }
}

@Composable
private fun Tile(label: String, icon: ImageVector, selected: Boolean, onClick: () -> Unit) {
    val shape = RoundedCornerShape(14.dp)
    Surface(
        shape = shape,
        color = if (selected) MaterialTheme.colorScheme.primaryContainer else cardColor(),
        shadowElevation = if (selected) 3.dp else 1.dp,
        modifier = Modifier.width(76.dp).height(66.dp).clip(shape).clickable(onClick = onClick),
    ) {
        Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center) {
            Icon(
                icon,
                null,
                Modifier.size(20.dp),
                tint = if (selected) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurface,
            )
            Spacer(Modifier.height(6.dp))
            Text(label, style = MaterialTheme.typography.labelMedium.copy(fontSize = 11.sp), maxLines = 1)
        }
    }
}

@Composable
private fun AiPromoCard(onTry: () -> Unit) {
    val primary = MaterialTheme.colorScheme.primary
    Box(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(20.dp))
            .background(
                Brush.linearGradient(
                    listOf(MaterialTheme.colorScheme.primaryContainer, MaterialTheme.colorScheme.primaryContainer.copy(alpha = 0.45f)),
                ),
            )
            .padding(16.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Text(
                    "Novo",
                    style = MaterialTheme.typography.labelMedium.copy(fontSize = 11.sp),
                    color = primary,
                    modifier = Modifier
                        .clip(RoundedCornerShape(50))
                        .background(cardColor().copy(alpha = 0.7f))
                        .padding(horizontal = 9.dp, vertical = 2.dp),
                )
                Text(
                    "Modo IA",
                    style = MaterialTheme.typography.titleLarge.copy(fontWeight = FontWeight.Bold, fontSize = 20.sp),
                    modifier = Modifier.padding(top = 6.dp),
                )
                Text(
                    "Respostas mais completas, com contexto e fontes.",
                    style = MaterialTheme.typography.bodySmall.copy(fontSize = 13.sp, lineHeight = 18.sp),
                    color = MaterialTheme.colorScheme.onSurface,
                    modifier = Modifier.padding(top = 2.dp, bottom = 12.dp),
                )
                Button(
                    onClick = onTry,
                    shape = RoundedCornerShape(50),
                    colors = ButtonDefaults.buttonColors(containerColor = primary),
                    contentPadding = PaddingValues(horizontal = 16.dp, vertical = 0.dp),
                    modifier = Modifier.height(36.dp),
                ) {
                    Text("Experimentar", style = MaterialTheme.typography.labelLarge.copy(fontSize = 13.sp))
                    Spacer(Modifier.width(6.dp))
                    Icon(Icons.AutoMirrored.Filled.ArrowForward, null, Modifier.size(16.dp))
                }
            }
            AiIllustration(Modifier.width(110.dp).height(100.dp))
        }
    }
}

/** Desenho do card do Modo IA: uma página com imagem e linhas, e o selo de brilho. */
@Composable
private fun AiIllustration(modifier: Modifier) {
    val primary = MaterialTheme.colorScheme.primary
    val line = primary.copy(alpha = 0.28f)
    Box(modifier) {
        // página de trás
        Box(
            Modifier.offset(x = 16.dp, y = 20.dp).width(84.dp).height(66.dp)
                .rotate(-6f).clip(RoundedCornerShape(12.dp)).background(Color.White.copy(alpha = 0.55f)),
        )
        // página da frente
        Box(
            Modifier.offset(x = 4.dp, y = 12.dp).width(88.dp).height(68.dp).rotate(-6f)
                .shadow(8.dp, RoundedCornerShape(12.dp)).clip(RoundedCornerShape(12.dp)).background(Color.White)
                .padding(8.dp),
        ) {
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Box(Modifier.width(52.dp).height(5.dp).clip(RoundedCornerShape(3.dp)).background(line))
                Box(Modifier.width(38.dp).height(5.dp).clip(RoundedCornerShape(3.dp)).background(line))
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    Box(
                        Modifier.width(28.dp).height(22.dp).clip(RoundedCornerShape(6.dp))
                            .background(Brush.verticalGradient(listOf(Color(0xFFB9A7FF), primary))),
                    )
                    Column(verticalArrangement = Arrangement.spacedBy(5.dp), modifier = Modifier.padding(top = 2.dp)) {
                        Box(Modifier.width(36.dp).height(4.dp).clip(RoundedCornerShape(2.dp)).background(line))
                        Box(Modifier.width(30.dp).height(4.dp).clip(RoundedCornerShape(2.dp)).background(line))
                        Box(Modifier.width(34.dp).height(4.dp).clip(RoundedCornerShape(2.dp)).background(line))
                    }
                }
            }
        }
        // selo
        Box(
            Modifier.align(Alignment.TopEnd).size(30.dp).shadow(5.dp, RoundedCornerShape(9.dp))
                .clip(RoundedCornerShape(9.dp)).background(primary),
            contentAlignment = Alignment.Center,
        ) {
            Icon(Icons.Filled.AutoAwesome, null, Modifier.size(16.dp), tint = Color.White)
        }
    }
}

// ---------------- cards de informação ----------------

private val InfoW = 132.dp
private val InfoH = 84.dp

@Composable
private fun InfoCard(title: String, icon: ImageVector, onClick: () -> Unit, body: @Composable () -> Unit) {
    SoftCard(Modifier.width(InfoW).heightIn(min = InfoH).fillMaxHeight(), onClick = onClick) {
        Column(Modifier.padding(12.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Icon(icon, null, Modifier.size(15.dp), tint = MaterialTheme.colorScheme.primary)
                Spacer(Modifier.width(5.dp))
                Text(title, style = MaterialTheme.typography.titleSmall.copy(fontSize = 13.sp))
            }
            Spacer(Modifier.height(6.dp))
            body()
        }
    }
}

@Composable
private fun WeatherCard(w: WeatherNow?, loading: Boolean, allowed: Boolean, onClick: () -> Unit) {
    SoftCard(Modifier.width(InfoW + 20.dp).heightIn(min = InfoH).fillMaxHeight(), onClick = onClick) {
        Column(Modifier.padding(12.dp)) {
            Text(
                w?.city?.takeIf { it.isNotBlank() } ?: "Clima",
                style = MaterialTheme.typography.titleSmall.copy(fontSize = 13.sp),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Spacer(Modifier.height(4.dp))
            when {
                w != null -> Column {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        WeatherIcon(w, Modifier.size(26.dp))
                        Spacer(Modifier.width(8.dp))
                        Text("${w.tempC}°", style = MaterialTheme.typography.titleLarge.copy(fontWeight = FontWeight.Bold, fontSize = 20.sp))
                    }
                    Text(
                        "${w.label} · ${w.humidity}%",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.padding(top = 2.dp),
                    )
                }
                loading -> CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 2.dp)
                else -> Row(verticalAlignment = Alignment.CenterVertically) {
                    Icon(Icons.Filled.WbSunny, null, Modifier.size(24.dp), tint = Color(0xFFFFB300))
                    Spacer(Modifier.width(8.dp))
                    Text(
                        if (allowed) "Toque para atualizar" else "Toque para ver o clima perto de você",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        }
    }
}

@Composable
private fun WeatherIcon(w: WeatherNow, modifier: Modifier) {
    val sun = Color(0xFFFFB300)
    val cloud = Color(0xFF9AA7BD)
    val rain = Color(0xFF3F8CFF)
    val (icon, tint) = when (w.code) {
        0, 1 -> if (w.isDay) Icons.Filled.WbSunny to sun else Icons.Filled.NightsStay to Color(0xFF7B8CC9)
        2 -> Icons.Filled.WbCloudy to cloud
        3, 45, 48 -> Icons.Filled.Cloud to cloud
        in 51..67, 80, 81, 82 -> Icons.Filled.WaterDrop to rain
        in 71..77, 85, 86 -> Icons.Filled.AcUnit to Color(0xFF7FC4E8)
        95, 96, 99 -> Icons.Filled.FlashOn to Color(0xFFFFA000)
        else -> Icons.Filled.Cloud to cloud
    }
    Icon(icon, w.label, modifier, tint = tint)
}

// ---------------- temas ----------------

@Composable
private fun ThemeCard(t: Theme, modifier: Modifier, onClick: () -> Unit) {
    val surface = cardColor()
    SoftCard(modifier.height(58.dp), onClick = onClick) {
        Box(Modifier.fillMaxSize().background(themeTint(t.icon).copy(alpha = 0.18f)))
        if (t.image.isNotBlank()) {
            AsyncImage(
                model = ImageRequest.Builder(LocalContext.current).data(t.image).crossfade(true).build(),
                contentDescription = null,
                contentScale = ContentScale.Crop,
                modifier = Modifier.align(Alignment.CenterEnd).fillMaxHeight().fillMaxWidth(0.62f),
            )
        }
        // a foto some no branco do lado do texto
        Box(
            Modifier.fillMaxSize().background(
                Brush.horizontalGradient(0f to surface, 0.38f to surface, 0.78f to surface.copy(alpha = 0f)),
            ),
        )
        Column(Modifier.align(Alignment.CenterStart).padding(start = 10.dp)) {
            Icon(themeIcon(t.icon), null, Modifier.size(17.dp), tint = MaterialTheme.colorScheme.onSurface)
            Spacer(Modifier.height(3.dp))
            Text(t.label, style = MaterialTheme.typography.labelLarge.copy(fontSize = 12.sp, fontWeight = FontWeight.SemiBold), maxLines = 1, overflow = TextOverflow.Visible)
        }
    }
}

// ---------------- histórico ----------------

@Composable
fun HistoryContent(
    recents: List<Recent>,
    signedIn: Boolean,
    onSignIn: () -> Unit,
    onSearch: (String) -> Unit,
    onRemove: (String) -> Unit,
    onClear: () -> Unit,
) {
    Column(Modifier.fillMaxWidth()) {
        Row(Modifier.fillMaxWidth().padding(top = 20.dp, bottom = 12.dp), verticalAlignment = Alignment.CenterVertically) {
            Text("Histórico", style = MaterialTheme.typography.headlineMedium, modifier = Modifier.weight(1f))
            if (recents.isNotEmpty()) TextButton(onClick = onClear) { Text("Limpar tudo") }
        }
        val where = if (signedIn) "Elas ficam na sua Conta Kobbo, em todos os aparelhos." else "Elas ficam só neste aparelho."
        if (recents.isEmpty()) {
            Text(
                "Suas buscas aparecem aqui. $where",
                style = MaterialTheme.typography.bodyLarge,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(top = 8.dp),
            )
        } else {
            SoftCard(Modifier.fillMaxWidth()) {
                Column { recents.forEach { r -> RecentRow(r, { onSearch(r.q) }, { onRemove(r.q) }) } }
            }
            Text(
                if (signedIn) "Suas buscas ficam na sua Conta Kobbo." else "Suas buscas ficam só neste aparelho.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(top = 8.dp, start = 8.dp),
            )
        }
        if (!signedIn) {
            TextButton(onClick = onSignIn, modifier = Modifier.padding(top = 4.dp)) {
                Text("Entrar para ver em todos os aparelhos")
            }
        }
        Spacer(Modifier.height(24.dp))
    }
}

@Composable
private fun RecentRow(r: Recent, onClick: () -> Unit, onRemove: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().clickable(onClick = onClick).padding(start = 16.dp, end = 4.dp).height(56.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(Icons.Default.History, null, Modifier.size(18.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
        Spacer(Modifier.width(14.dp))
        Column(Modifier.weight(1f)) {
            Text(r.q, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(ago(r.t), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        IconButton(onClick = onRemove) {
            Icon(Icons.Default.Close, "Remover ${r.q} do histórico", Modifier.size(18.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}

// ---------------- conta ----------------

@Composable
fun AccountDialog(
    user: AccountUser?,
    signingIn: Boolean,
    onSignIn: () -> Unit,
    onSignOut: () -> Unit,
    onManage: () -> Unit,
    onEditName: () -> Unit,
    onDismiss: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onDismiss,
        icon = { BrandMark(40.dp) },
        title = { Text(if (user != null) user.name.ifBlank { "Conta Kobbo" } else "Entre com a Conta Kobbo") },
        text = {
            Column {
                if (user != null) {
                    if (user.email.isNotBlank()) {
                        Text(user.email, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        Spacer(Modifier.height(8.dp))
                    }
                    Text(
                        "Suas buscas ficam salvas na sua conta e aparecem no site e em outros aparelhos.",
                        style = MaterialTheme.typography.bodyMedium,
                    )
                    Spacer(Modifier.height(8.dp))
                    TextButton(onClick = onManage, contentPadding = androidx.compose.foundation.layout.PaddingValues(0.dp)) {
                        Text("Gerenciar a Conta Kobbo")
                    }
                } else {
                    Text(
                        "Com a conta, seu histórico de buscas acompanha você no celular e no computador. Sem ela, tudo fica só neste aparelho.",
                        style = MaterialTheme.typography.bodyMedium,
                    )
                    Spacer(Modifier.height(4.dp))
                    TextButton(onClick = onEditName, contentPadding = androidx.compose.foundation.layout.PaddingValues(0.dp)) {
                        Text("Só mudar o nome da saudação")
                    }
                }
            }
        },
        confirmButton = {
            if (user != null) {
                TextButton(onClick = onSignOut) { Text("Sair") }
            } else {
                androidx.compose.material3.Button(onClick = onSignIn, enabled = !signingIn) {
                    Text(if (signingIn) "Abrindo…" else "Entrar")
                }
            }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text("Fechar") } },
    )
}

// ---------------- nome ----------------

@Composable
fun NameDialog(initial: String, onSave: (String) -> Unit, onDismiss: () -> Unit) {
    var text by remember { mutableStateOf(initial) }
    AlertDialog(
        onDismissRequest = onDismiss,
        icon = { BrandMark(40.dp) },
        title = { Text("Como podemos te chamar?") },
        text = {
            Column {
                Text(
                    "Usamos só para a saudação da tela inicial. Fica neste aparelho.",
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Spacer(Modifier.height(12.dp))
                OutlinedTextField(
                    value = text,
                    onValueChange = { text = it.take(40) },
                    singleLine = true,
                    placeholder = { Text("Seu nome") },
                    keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Words),
                    shape = RoundedCornerShape(14.dp),
                )
            }
        },
        confirmButton = { TextButton(onClick = { onSave(text) }) { Text("Salvar") } },
        dismissButton = { TextButton(onClick = onDismiss) { Text("Agora não") } },
    )
}

@Composable
fun Chip(label: String, onClick: () -> Unit) {
    androidx.compose.material3.AssistChip(
        onClick = onClick,
        label = { Text(label, maxLines = 1) },
        shape = RoundedCornerShape(50),
        colors = androidx.compose.material3.AssistChipDefaults.assistChipColors(containerColor = cardColor()),
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.outline),
    )
}

fun currentGreeting(): String = greeting(Calendar.getInstance().get(Calendar.HOUR_OF_DAY))
