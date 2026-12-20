package br.com.kobbo.search.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.AutoAwesome
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Mic
import androidx.compose.material.icons.filled.NorthWest
import androidx.compose.material.icons.filled.Search
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilterChipDefaults
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp

/**
 * Campo de busca com voz, limpar, modo Buscar/Perguntar e sugestões.
 * `onBack` não nulo mostra a seta de voltar no lugar da lupa.
 */
@Composable
fun SearchBar(
    value: TextFieldValue,
    onValueChange: (TextFieldValue) -> Unit,
    ask: Boolean,
    onAskChange: (Boolean) -> Unit,
    askEnabled: Boolean,
    suggestions: List<String>,
    onSubmit: (String) -> Unit,
    onVoice: (() -> Unit)?,
    focusRequester: FocusRequester,
    onFocus: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
    onBack: (() -> Unit)? = null,
    /** mostra Buscar/Perguntar abaixo (na tela de resultados; no início o Modo IA fica nos atalhos) */
    showModes: Boolean = true,
) {
    Column(modifier) {
        Surface(
            shape = RoundedCornerShape(30.dp),
            color = MaterialTheme.colorScheme.surfaceContainerLowest,
            border = androidx.compose.foundation.BorderStroke(
                1.5.dp,
                MaterialTheme.colorScheme.primary.copy(alpha = if (ask) 0.9f else 0.55f),
            ),
            shadowElevation = 3.dp,
            tonalElevation = 0.dp,
        ) {
            Column {
                Row(
                    Modifier.fillMaxWidth().height(60.dp).padding(start = 6.dp, end = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (onBack != null) {
                        IconButton(onClick = onBack) { Icon(Icons.AutoMirrored.Filled.ArrowBack, "Voltar ao início") }
                    } else {
                        Icon(
                            if (ask) Icons.Default.AutoAwesome else Icons.Default.Search,
                            null,
                            Modifier.padding(start = 14.dp, end = 4.dp).size(26.dp),
                            tint = if (ask) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurface,
                        )
                    }
                    BasicTextField(
                        value = value,
                        onValueChange = onValueChange,
                        singleLine = true,
                        textStyle = MaterialTheme.typography.bodyLarge.copy(color = MaterialTheme.colorScheme.onSurface),
                        cursorBrush = SolidColor(MaterialTheme.colorScheme.primary),
                        keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search, capitalization = KeyboardCapitalization.None, autoCorrectEnabled = true),
                        keyboardActions = KeyboardActions(onSearch = { onSubmit(value.text) }),
                        modifier = Modifier
                            .weight(1f)
                            .padding(horizontal = 8.dp)
                            .focusRequester(focusRequester)
                            .onFocusChanged { onFocus(it.isFocused) },
                        decorationBox = { inner ->
                            if (value.text.isEmpty()) {
                                Text(
                                    if (ask) "Pergunte ao Modo IA…" else "O que você quer encontrar?",
                                    style = MaterialTheme.typography.bodyLarge,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                            inner()
                        },
                    )
                    if (value.text.isNotEmpty()) {
                        IconButton(onClick = {
                            onValueChange(TextFieldValue(""))
                            focusRequester.requestFocus()
                        }) { Icon(Icons.Default.Close, "Limpar") }
                    }
                    if (onVoice != null) {
                        IconButton(onClick = onVoice) {
                            Icon(Icons.Default.Mic, "Buscar por voz", tint = MaterialTheme.colorScheme.primary)
                        }
                    }
                }
                if (suggestions.isNotEmpty()) {
                    HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                    suggestions.take(8).forEach { s ->
                        Row(
                            Modifier
                                .fillMaxWidth()
                                .clickable { onSubmit(s) }
                                .padding(start = 16.dp, end = 4.dp)
                                .height(48.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Icon(Icons.Default.Search, null, Modifier.size(18.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
                            Spacer(Modifier.width(14.dp))
                            Text(s, Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge, maxLines = 1)
                            IconButton(onClick = { onValueChange(TextFieldValue("$s ", TextRange(s.length + 1))) }) {
                                Icon(Icons.Default.NorthWest, "Completar com $s", Modifier.size(18.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
                            }
                        }
                    }
                }
            }
        }
        if (askEnabled && showModes) {
            Row(Modifier.padding(top = 10.dp, start = 4.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                ModeChip("Buscar", !ask) { onAskChange(false) }
                ModeChip("Perguntar", ask) { onAskChange(true) }
            }
        }
    }
}

@Composable
private fun ModeChip(label: String, selected: Boolean, onClick: () -> Unit) {
    FilterChip(
        selected = selected,
        onClick = onClick,
        label = { Text(label) },
        shape = CircleShape,
        colors = FilterChipDefaults.filterChipColors(
            selectedContainerColor = MaterialTheme.colorScheme.onSurface,
            selectedLabelColor = MaterialTheme.colorScheme.surface,
        ),
        border = FilterChipDefaults.filterChipBorder(enabled = true, selected = selected, borderColor = MaterialTheme.colorScheme.outline),
    )
}

/** Símbolo no quadrado azul + "Kobbo", como no cabeçalho do início. */
@Composable
fun Logo(modifier: Modifier = Modifier, small: Boolean = false) {
    Row(modifier, verticalAlignment = Alignment.CenterVertically) {
        BrandMark(if (small) 30.dp else 40.dp)
        Spacer(Modifier.width(10.dp))
        Text(
            "Kobbo",
            style = (if (small) MaterialTheme.typography.titleLarge else MaterialTheme.typography.headlineSmall)
                .copy(fontWeight = androidx.compose.ui.text.font.FontWeight.Bold),
            color = MaterialTheme.colorScheme.onSurface,
        )
    }
}

@Composable
fun Dot(modifier: Modifier = Modifier) {
    Spacer(modifier.size(6.dp).background(MaterialTheme.colorScheme.primary, CircleShape))
}
