package br.com.kobbo.search.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.History
import androidx.compose.material3.AssistChip
import androidx.compose.material3.AssistChipDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import br.com.kobbo.search.data.Recent
import java.util.Calendar

private val TIPS = listOf(
    "\"pão de fermentação natural\"" to "\"frase exata\"",
    "imposto de renda site:gov.br" to "site:gov.br",
    "receita bolo -chocolate" to "-excluir palavra",
    "vinho OR espumante" to "isto OR aquilo",
)

/** Parte de baixo da tela inicial (a barra de busca fica por cima, no App). */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun HomeContent(
    state: UiState,
    onSearch: (String) -> Unit,
    onRemoveRecent: (String) -> Unit,
    onClearRecents: () -> Unit,
    onOpenBot: () -> Unit,
) {
    Column(Modifier.fillMaxWidth()) {
        if (state.recents.isNotEmpty()) {
            Row(Modifier.fillMaxWidth().padding(top = 28.dp), verticalAlignment = Alignment.CenterVertically) {
                Text("CONTINUAR DE ONDE PAROU", style = LabelCaps, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.weight(1f))
                TextButton(onClick = onClearRecents) { Text("Limpar") }
            }
            Surface(shape = RoundedCornerShape(20.dp), color = MaterialTheme.colorScheme.surfaceContainerLowest) {
                Column {
                    state.recents.take(6).forEach { r -> RecentRow(r, { onSearch(r.q) }, { onRemoveRecent(r.q) }) }
                }
            }
            Text(
                "Suas buscas ficam só neste aparelho.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(top = 8.dp, start = 8.dp),
            )
        }

        val top = state.home?.top.orEmpty()
        Text(
            if (top.isNotEmpty()) "EM ALTA" else "DICAS DE BUSCA",
            style = LabelCaps,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.padding(top = 28.dp, bottom = 8.dp),
        )
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(0.dp)) {
            if (top.isNotEmpty()) {
                top.forEach { t -> Chip(t) { onSearch(t) } }
            } else {
                TIPS.forEach { (q, label) -> Chip(label) { onSearch(q) } }
            }
        }

        Spacer(Modifier.height(36.dp))
        val foot = state.homeError ?: state.home?.let { "${fmtInt(it.docs)} páginas no índice" }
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
        Spacer(Modifier.height(24.dp))
    }
}

@Composable
private fun RecentRow(r: Recent, onClick: () -> Unit, onRemove: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().clickable(onClick = onClick).padding(start = 16.dp, end = 4.dp).height(52.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(Icons.Default.History, null, Modifier.size(18.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
        Spacer(Modifier.width(14.dp))
        Column(Modifier.weight(1f)) {
            Text(r.q, style = MaterialTheme.typography.bodyLarge, maxLines = 1)
            Text(ago(r.t), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        IconButton(onClick = onRemove) {
            Icon(Icons.Default.Close, "Remover ${r.q} das recentes", Modifier.size(18.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}

@Composable
fun Chip(label: String, onClick: () -> Unit) {
    AssistChip(
        onClick = onClick,
        label = { Text(label, maxLines = 1) },
        shape = RoundedCornerShape(50),
        colors = AssistChipDefaults.assistChipColors(containerColor = MaterialTheme.colorScheme.surfaceContainerLowest),
        border = AssistChipDefaults.assistChipBorder(enabled = true, borderColor = MaterialTheme.colorScheme.outline),
    )
}

fun currentGreeting(): String = greeting(Calendar.getInstance().get(Calendar.HOUR_OF_DAY))
