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
import androidx.compose.ui.unit.sp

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
            shape = RoundedCornerShape(26.dp),
            color = MaterialTheme.colorScheme.surfaceContainerLowest,
            border = androidx.compose.foundation.BorderStroke(
                1.dp,
                MaterialTheme.colorScheme.primary.copy(alpha = if (ask) 0.9f else 0.5f),
            ),
            shadowElevation = 2.dp,
            tonalElevation = 0.dp,
        ) {
            Column {
                Row(
                    Modifier.fillMaxWidth().height(50.dp).padding(start = 4.dp, end = 4.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (onBack != null) {
                        IconButton(onClick = onBack) { Icon(Icons.AutoMirrored.Filled.ArrowBack, "Voltar ao início") }
                    } else {
                        Icon(
                            if (ask) Icons.Default.AutoAwesome else Icons.Default.Search,
                            null,
                            Modifier.padding(start = 12.dp, end = 2.dp).size(20.dp),
                            tint = if (ask) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurface,
                        )
                    }
                    BasicTextField(
                        value = value,
                        onValueChange = onValueChange,
                        singleLine = true,
                        textStyle = MaterialTheme.typography.bodyMedium.copy(fontSize = 15.sp, color = MaterialTheme.colorScheme.onSurface),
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
                                    style = MaterialTheme.typography.bodyMedium.copy(fontSize = 15.sp),
                                    maxLines = 1,
                                    overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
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
                            Icon(Icons.Default.Mic, "Buscar por voz", Modifier.size(20.dp), tint = MaterialTheme.colorScheme.primary)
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
        BrandMark(if (small) 26.dp else 34.dp)
        Spacer(Modifier.width(8.dp))
        Text(
            "Kobbo",
            style = MaterialTheme.typography.titleLarge
                .copy(fontWeight = androidx.compose.ui.text.font.FontWeight.Bold, fontSize = if (small) 18.sp else 22.sp),
            color = MaterialTheme.colorScheme.onSurface,
        )
    }
}

@Composable
fun Dot(modifier: Modifier = Modifier) {
    Spacer(modifier.size(6.dp).background(MaterialTheme.colorScheme.primary, CircleShape))
}
