package br.com.kobbo.search.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowForward
import androidx.compose.material.icons.filled.AutoAwesome
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withLink
import androidx.compose.ui.unit.dp
import br.com.kobbo.search.data.EntitySummary
import br.com.kobbo.search.data.Hit
import br.com.kobbo.search.data.KobboApi
import br.com.kobbo.search.data.Panel
import br.com.kobbo.search.data.PanelRef
import coil.compose.AsyncImage

@Composable
fun CardBox(modifier: Modifier = Modifier, content: @Composable () -> Unit) {
    Surface(modifier.fillMaxWidth(), shape = RoundedCornerShape(20.dp), color = MaterialTheme.colorScheme.surfaceContainerLowest) {
        Box(Modifier.padding(16.dp)) { content() }
    }
}

/** Um resultado da web. */
@Composable
fun HitItem(hit: Hit, onOpen: () -> Unit) {
    val badge = remember(hit.host) { hostBadge(hit.host) }
    val path = remember(hit.url) { urlPath(hit.url) }
    val snippet = remember(hit.snippet) { snippetText(hit.snippet) }
    val hostColor = MaterialTheme.colorScheme.onSurface
    Surface(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(20.dp)).clickable(role = Role.Button, onClick = onOpen),
        shape = RoundedCornerShape(20.dp),
        color = MaterialTheme.colorScheme.surfaceContainerLowest,
    ) {
        Column(Modifier.padding(16.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Box(Modifier.size(26.dp).background(badge.bg, CircleShape), contentAlignment = Alignment.Center) {
                    Text(badge.letter, color = badge.fg, style = MaterialTheme.typography.labelMedium)
                }
                Spacer(Modifier.width(10.dp))
                Text(
                    buildAnnotatedString {
                        withStyleSafe(SpanStyle(color = hostColor, fontWeight = FontWeight.Medium)) {
                            append(hit.host.removePrefix("www."))
                        }
                        if (path.isNotEmpty()) append(" › $path")
                    },
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            Spacer(Modifier.height(8.dp))
            Text(
                hit.title.ifBlank { hit.url },
                style = MaterialTheme.typography.titleMedium,
                color = MaterialTheme.colorScheme.primary,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            if (hit.snippet.isNotBlank()) {
                Spacer(Modifier.height(4.dp))
                Text(snippet, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 4, overflow = TextOverflow.Ellipsis)
            }
            if (hit.source == "mojeek") {
                Spacer(Modifier.height(6.dp))
                Text(
                    "via Mojeek",
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier
                        .border(1.dp, MaterialTheme.colorScheme.outlineVariant, androidx.compose.foundation.shape.RoundedCornerShape(50))
                        .padding(horizontal = 7.dp, vertical = 1.dp),
                )
            }
        }
    }
}

private inline fun androidx.compose.ui.text.AnnotatedString.Builder.withStyleSafe(style: SpanStyle, block: () -> Unit) {
    val i = pushStyle(style)
    block()
    pop(i)
}

/** Resumo com IA: botão, texto em streaming com [n] clicáveis e fontes. */
@Composable
fun AnswerCard(query: String, a: AnswerState, onStart: () -> Unit, onOpen: (String) -> Unit) {
    CardBox {
        Column {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Icon(Icons.Default.AutoAwesome, null, Modifier.size(14.dp), tint = MaterialTheme.colorScheme.primary)
                Spacer(Modifier.width(6.dp))
                Text("RESUMO", style = LabelCaps, color = MaterialTheme.colorScheme.primary)
                if (a.loading) {
                    Spacer(Modifier.width(10.dp))
                    CircularProgressIndicator(Modifier.size(12.dp), strokeWidth = 2.dp)
                }
            }
            Spacer(Modifier.height(8.dp))
            when {
                !a.started -> {
                    Text(query, style = MaterialTheme.typography.titleLarge)
                    Spacer(Modifier.height(12.dp))
                    Button(onClick = onStart) { Text("Resumir com IA") }
                }
                a.error != null -> Text(a.error, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                a.text.isEmpty() -> Text("Lendo as páginas…", style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                else -> {
                    val linkColor = MaterialTheme.colorScheme.primary
                    val txt = remember(a.text, a.sources) {
                        buildAnnotatedString {
                            var last = 0
                            Regex("\\[(\\d+)]").findAll(a.text).forEach { m ->
                                append(a.text.substring(last, m.range.first))
                                val n = m.groupValues[1].toInt()
                                val src = a.sources.firstOrNull { it.n == n }
                                if (src != null) {
                                    withLink(
                                        LinkAnnotation.Url(
                                            src.url,
                                            TextLinkStyles(SpanStyle(color = linkColor, fontWeight = FontWeight.SemiBold)),
                                        ) { onOpen(src.url) },
                                    ) { append("[$n]") }
                                } else {
                                    append(m.value)
                                }
                                last = m.range.last + 1
                            }
                            append(a.text.substring(last))
                        }
                    }
                    Text(txt, style = MaterialTheme.typography.bodyLarge)
                }
            }
            if (a.sources.isNotEmpty()) {
                Spacer(Modifier.height(12.dp))
                SourceChips(a.sources.map { "${it.n} · ${hostOf(it.url)}" to it.url }, onOpen)
            }
            if (a.started && a.error == null) {
                Spacer(Modifier.height(10.dp))
                Text(
                    "Gerado por IA a partir das páginas abaixo. Confira nas fontes.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun SourceChips(items: List<Pair<String, String>>, onOpen: (String) -> Unit) {
    FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        items.forEach { (label, url) ->
            Surface(
                shape = RoundedCornerShape(8.dp),
                color = MaterialTheme.colorScheme.surfaceContainerHigh,
                modifier = Modifier.clip(RoundedCornerShape(8.dp)).clickable { onOpen(url) },
            ) {
                Text(label, Modifier.padding(horizontal = 8.dp, vertical = 5.dp), style = MaterialTheme.typography.labelMedium, maxLines = 1)
            }
        }
    }
}

private fun hostOf(url: String) = runCatching { android.net.Uri.parse(url).host!!.removePrefix("www.") }.getOrDefault(url)

/** Ficha da entidade (Wikidata + Wikipedia + Commons). */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun EntityCard(
    p: Panel,
    summary: EntitySummary?,
    onOpen: (String) -> Unit,
    onEntity: (label: String, id: String) -> Unit,
) {
    var imageOk by remember(p.id) { mutableStateOf(false) }
    val credit = summary?.image
    CardBox {
        Column {
            // a imagem só aparece com o crédito da licença
            if (p.image && credit != null) {
                AnimatedVisibility(visible = imageOk) {
                    Column {
                        AsyncImage(
                            model = KobboApi.entityImageUrl(p.id),
                            contentDescription = p.label,
                            contentScale = if (p.image_fit == "contain") ContentScale.Fit else ContentScale.Crop,
                            onSuccess = { imageOk = true },
                            modifier = Modifier
                                .fillMaxWidth()
                                .aspectRatio(16f / 10f)
                                .clip(RoundedCornerShape(14.dp))
                                .background(MaterialTheme.colorScheme.surfaceContainerHigh),
                        )
                        Text(
                            "Foto: ${credit.author} · ${credit.license}",
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.padding(top = 4.dp, bottom = 10.dp).clickable { onOpen(credit.page) },
                        )
                    }
                }
                if (!imageOk) {
                    // carrega escondida e só mostra quando chegou
                    AsyncImage(model = KobboApi.entityImageUrl(p.id), contentDescription = null, onSuccess = { imageOk = true }, modifier = Modifier.size(1.dp))
                }
            }
            Text(p.label, style = MaterialTheme.typography.headlineSmall)
            if (p.desc.isNotBlank()) {
                Text(p.desc, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            summary?.extract?.takeIf { it.isNotBlank() }?.let { ext ->
                Spacer(Modifier.height(10.dp))
                Text(ext, style = MaterialTheme.typography.bodyMedium, maxLines = 6, overflow = TextOverflow.Ellipsis)
                summary.url?.let { u ->
                    Text(
                        "Wikipedia",
                        style = MaterialTheme.typography.labelLarge,
                        color = MaterialTheme.colorScheme.primary,
                        modifier = Modifier.padding(top = 4.dp).clickable { onOpen(u) },
                    )
                }
            }
            if (p.rows.isNotEmpty()) {
                Spacer(Modifier.height(10.dp))
                HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                p.rows.forEach { row ->
                    Row(Modifier.fillMaxWidth().padding(vertical = 6.dp)) {
                        Text(row.label, style = MaterialTheme.typography.bodySmall, fontWeight = FontWeight.SemiBold, modifier = Modifier.width(110.dp))
                        val linkColor = MaterialTheme.colorScheme.primary
                        Text(
                            buildAnnotatedString {
                                row.parts.forEachIndexed { i, part ->
                                    if (i > 0) append(row.sep)
                                    if (part.id != null) {
                                        withLink(LinkAnnotation.Clickable(part.id, TextLinkStyles(SpanStyle(color = linkColor))) { onEntity(part.text, part.id) }) {
                                            append(part.text)
                                        }
                                    } else {
                                        append(part.text)
                                    }
                                }
                            },
                            style = MaterialTheme.typography.bodySmall,
                            modifier = Modifier.weight(1f),
                        )
                    }
                }
            }
            if (p.website != null || p.map_url != null) {
                Spacer(Modifier.height(8.dp))
                FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    p.website?.let { w -> Chip("Site oficial · ${w.host}") { onOpen(w.url) } }
                    p.map_url?.let { m -> Chip("Ver no mapa") { onOpen(m) } }
                }
            }
            if (p.others.isNotEmpty()) {
                Spacer(Modifier.height(10.dp))
                Text("Também pode ser", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                p.others.forEach { r -> RefRow(r) { onEntity(r.label, r.id) } }
            }
            if (p.related.isNotEmpty()) {
                Spacer(Modifier.height(12.dp))
                Text("Veja também", style = MaterialTheme.typography.titleSmall)
                Spacer(Modifier.height(6.dp))
                p.related.forEach { r -> RefRow(r) { onEntity(r.label, r.id) } }
            }
            Spacer(Modifier.height(10.dp))
            Text(
                "Dados: Wikidata · texto: Wikipedia (CC BY-SA)",
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.clickable { onOpen(p.wikidata_url) },
            )
        }
    }
}

@Composable
private fun RefRow(r: PanelRef, onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(10.dp)).clickable(onClick = onClick).padding(vertical = 8.dp, horizontal = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(r.label, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.Medium)
            if (r.desc.isNotBlank()) {
                Text(r.desc, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
        Icon(Icons.AutoMirrored.Filled.ArrowForward, null, Modifier.size(16.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

/** "Aprofundar": buscas relacionadas. */
@Composable
fun RelatedCard(items: List<String>, onSearch: (String) -> Unit) {
    CardBox {
        Column {
            Text("APROFUNDAR", style = LabelCaps, color = MaterialTheme.colorScheme.onSurfaceVariant)
            Spacer(Modifier.height(6.dp))
            items.forEach { q ->
                Row(
                    Modifier.fillMaxWidth().clip(RoundedCornerShape(10.dp)).clickable { onSearch(q) }.padding(vertical = 10.dp, horizontal = 4.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(q, style = MaterialTheme.typography.bodyLarge, modifier = Modifier.weight(1f))
                    Icon(Icons.AutoMirrored.Filled.ArrowForward, null, Modifier.size(16.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
                }
            }
        }
    }
}

@Composable
fun Notice(text: String, color: Color = MaterialTheme.colorScheme.onSurfaceVariant) {
    Text(text, style = MaterialTheme.typography.bodyMedium, color = color, modifier = Modifier.padding(vertical = 4.dp, horizontal = 4.dp))
}
