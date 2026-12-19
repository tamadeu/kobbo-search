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
) {
    Column(modifier) {
        Surface(
            shape = RoundedCornerShape(28.dp),
            color = MaterialTheme.colorScheme.surfaceContainerLowest,
            shadowElevation = 2.dp,
            tonalElevation = 0.dp,
        ) {
            Column {
                Row(
                    Modifier.fillMaxWidth().height(56.dp).padding(start = 4.dp, end = 4.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (onBack != null) {
                        IconButton(onClick = onBack) { Icon(Icons.AutoMirrored.Filled.ArrowBack, "Voltar ao início") }
                    } else {
                        Icon(
                            Icons.Default.Search,
                            null,
                            Modifier.padding(start = 12.dp, end = 4.dp).size(22.dp),
                            tint = MaterialTheme.colorScheme.onSurfaceVariant,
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
                                    if (ask) "Faça uma pergunta…" else "Pesquise ou pergunte…",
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
                        IconButton(onClick = onVoice) { Icon(Icons.Default.Mic, "Buscar por voz") }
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
        if (askEnabled) {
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

/** Símbolo + "kobbo search", como no site. */
@Composable
fun Logo(modifier: Modifier = Modifier, small: Boolean = false) {
    Row(modifier, verticalAlignment = Alignment.CenterVertically) {
        androidx.compose.foundation.Image(
            painter = androidx.compose.ui.res.painterResource(br.com.kobbo.search.R.drawable.ic_mark),
            contentDescription = null,
            modifier = Modifier.size(if (small) 24.dp else 30.dp),
        )
        Spacer(Modifier.width(8.dp))
        Text(
            "kobbo",
            style = (if (small) MaterialTheme.typography.titleLarge else MaterialTheme.typography.headlineSmall),
            color = MaterialTheme.colorScheme.onSurface,
        )
        Spacer(Modifier.width(6.dp))
        Text("search", style = MaterialTheme.typography.titleMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

@Composable
fun Dot(modifier: Modifier = Modifier) {
    Spacer(modifier.size(6.dp).background(MaterialTheme.colorScheme.primary, CircleShape))
}
