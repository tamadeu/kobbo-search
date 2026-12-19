package br.com.kobbo.search.ui

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.browser.customtabs.CustomTabColorSchemeParams
import androidx.browser.customtabs.CustomTabsIntent
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.withStyle
import java.text.NumberFormat
import java.util.Locale

private val ptBR = Locale.forLanguageTag("pt-BR")

fun fmtInt(n: Long): String = NumberFormat.getIntegerInstance(ptBR).format(n)

fun fmtSecs(ms: Long): String = String.format(ptBR, "%.2f s", ms / 1000.0)

/** Abre a página no navegador do usuário (Custom Tabs), ou num app que a aceite. */
fun openUrl(context: Context, url: String, toolbar: Color) {
    val uri = Uri.parse(url)
    try {
        CustomTabsIntent.Builder()
            .setShowTitle(true)
            .setShareState(CustomTabsIntent.SHARE_STATE_ON)
            .setDefaultColorSchemeParams(CustomTabColorSchemeParams.Builder().setToolbarColor(toolbar.toArgb()).build())
            .build()
            .launchUrl(context, uri)
    } catch (_: ActivityNotFoundException) {
        runCatching { context.startActivity(Intent(Intent.ACTION_VIEW, uri)) }
    }
}

fun shareText(context: Context, text: String) {
    val send = Intent(Intent.ACTION_SEND).apply {
        type = "text/plain"
        putExtra(Intent.EXTRA_TEXT, text)
    }
    context.startActivity(Intent.createChooser(send, null))
}

private val entities = mapOf("&amp;" to "&", "&lt;" to "<", "&gt;" to ">", "&quot;" to "\"", "&#39;" to "'", "&#x27;" to "'", "&nbsp;" to " ")

private fun unescape(s: String): String {
    if (!s.contains('&')) return s
    var out = s
    for ((k, v) in entities) out = out.replace(k, v)
    return out
}

/** Trecho do backend: texto escapado com os termos da busca em <b>. */
fun snippetText(html: String): AnnotatedString = buildAnnotatedString {
    var rest = html
    while (rest.isNotEmpty()) {
        val i = rest.indexOf("<b>")
        if (i < 0) {
            append(unescape(rest))
            break
        }
        append(unescape(rest.substring(0, i)))
        val j = rest.indexOf("</b>", i)
        val bold = if (j < 0) rest.substring(i + 3) else rest.substring(i + 3, j)
        withStyle(SpanStyle(fontWeight = FontWeight.SemiBold)) { append(unescape(bold)) }
        rest = if (j < 0) "" else rest.substring(j + 4)
    }
}

/** Inicial e cor estáveis por site, como na versão web (web/src/lib/format.ts). */
private val tints = listOf(
    0xFFE4E9FF to 0xFF2A3FB0,
    0xFFE1F1EA to 0xFF1D6B4F,
    0xFFFBE7DF to 0xFF9A3B17,
    0xFFEFE6FA to 0xFF5F3696,
    0xFFFFF1D6 to 0xFF7A5300,
    0xFFE3EEF5 to 0xFF245570,
)

data class HostBadge(val letter: String, val bg: Color, val fg: Color)

fun hostBadge(host: String): HostBadge {
    val name = host.removePrefix("www.")
    val letter = name.firstOrNull { it.isLetterOrDigit() }?.uppercase() ?: "·"
    var h = 0L
    for (b in name.toByteArray(Charsets.UTF_8)) h = (h * 31 + (b.toInt() and 0xFF)) and 0xFFFFFFFFL
    val (bg, fg) = tints[(h % tints.size).toInt()]
    return HostBadge(letter, Color(bg), Color(fg))
}

/** "a › b" a partir do caminho da URL. */
fun urlPath(url: String): String = runCatching {
    val p = Uri.parse(url).pathSegments.joinToString(" › ")
    if (p.length > 48) p.take(47) + "…" else p
}.getOrDefault("")

fun greeting(hour: Int) = when {
    hour < 5 -> "Boa noite"
    hour < 12 -> "Bom dia"
    hour < 18 -> "Boa tarde"
    else -> "Boa noite"
}

fun ago(ms: Long): String {
    val m = (System.currentTimeMillis() - ms) / 60_000
    return when {
        m < 1 -> "agora"
        m < 60 -> "há $m min"
        m < 60 * 24 -> "há ${m / 60} h"
        m < 60 * 48 -> "ontem"
        else -> "há ${m / 1440} dias"
    }
}
