package br.com.kobbo.search.ui

import android.content.Intent
import android.speech.RecognizerIntent
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Share
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import br.com.kobbo.search.data.KobboApi
import kotlinx.coroutines.flow.distinctUntilChanged

/** Pedido vindo de fora da tela: atalho, widget, "Compartilhar", seleção de texto. */
sealed interface Launch {
    data class Query(val text: String, val ask: Boolean = false) : Launch
    data class Focus(val ask: Boolean) : Launch
    data object Voice : Launch
}

@Composable
fun KobboApp(vm: SearchViewModel, launch: Launch?, onLaunchHandled: () -> Unit) {
    val state by vm.state.collectAsStateWithLifecycle()
    val context = LocalContext.current
    val focus = remember { FocusRequester() }
    val focusManager = LocalFocusManager.current
    val keyboard = LocalSoftwareKeyboardController.current
    val toolbar = MaterialTheme.colorScheme.surface

    var field by rememberSaveable(stateSaver = TextFieldValue.Saver) { mutableStateOf(TextFieldValue("")) }
    var ask by rememberSaveable { mutableStateOf(false) }
    var focused by remember { mutableStateOf(false) }
    val results = state.results
    val askEnabled = results?.first?.answer?.enabled ?: state.home?.answer_enabled ?: false

    fun submit(text: String, mode: Boolean = ask) {
        val q = text.trim()
        if (q.isEmpty()) return
        field = TextFieldValue(q, TextRange(q.length))
        ask = mode
        vm.search(q, mode)
        focusManager.clearFocus()
        keyboard?.hide()
    }

    val voiceAvailable = remember {
        context.packageManager.queryIntentActivities(Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH), 0).isNotEmpty()
    }
    val voice = rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) { r ->
        val text = r.data?.getStringArrayListExtra(RecognizerIntent.EXTRA_RESULTS)?.firstOrNull()
        if (!text.isNullOrBlank()) submit(text)
    }
    fun startVoice() {
        runCatching {
            voice.launch(
                Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH)
                    .putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_WEB_SEARCH)
                    .putExtra(RecognizerIntent.EXTRA_LANGUAGE, "pt-BR")
                    .putExtra(RecognizerIntent.EXTRA_PROMPT, "Fale o que procura"),
            )
        }
    }

    LaunchedEffect(launch) {
        when (launch) {
            is Launch.Query -> submit(launch.text, launch.ask)
            is Launch.Focus -> {
                vm.goHome()
                field = TextFieldValue("")
                ask = launch.ask
                focus.requestFocus()
                keyboard?.show()
            }
            Launch.Voice -> if (voiceAvailable) startVoice()
            null -> {}
        }
        if (launch != null) onLaunchHandled()
    }

    BackHandler(enabled = results != null || focused) {
        if (focused && state.suggestions.isNotEmpty()) {
            vm.clearSuggestions()
            focusManager.clearFocus()
        } else if (results != null) {
            vm.goHome()
            field = TextFieldValue("")
        } else {
            focusManager.clearFocus()
        }
    }

    val bar: @Composable (Modifier) -> Unit = { m ->
        SearchBar(
            value = field,
            onValueChange = {
                field = it
                if (focused) vm.onQueryTyping(it.text)
            },
            ask = ask,
            onAskChange = { mode ->
                ask = mode
                if (results != null && field.text.isNotBlank()) submit(field.text, mode)
            },
            askEnabled = askEnabled,
            suggestions = if (focused) state.suggestions else emptyList(),
            onSubmit = { submit(it) },
            onVoice = if (voiceAvailable) ::startVoice else null,
            focusRequester = focus,
            onFocus = {
                focused = it
                if (!it) vm.clearSuggestions()
            },
            modifier = m,
            onBack = if (results != null) {
                {
                    vm.goHome()
                    field = TextFieldValue("")
                }
            } else null,
        )
    }

    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        Box(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing), contentAlignment = Alignment.TopCenter) {
            if (results == null) {
                // início
                Column(
                    Modifier.widthIn(max = 640.dp).fillMaxWidth().verticalScroll(rememberScrollState()).padding(horizontal = 20.dp).imePadding(),
                ) {
                    Logo(Modifier.padding(top = 20.dp, bottom = 36.dp))
                    Text(currentGreeting(), style = MaterialTheme.typography.titleMedium, color = MaterialTheme.colorScheme.primary)
                    Text("O que você quer encontrar hoje?", style = MaterialTheme.typography.headlineMedium, modifier = Modifier.padding(top = 4.dp, bottom = 20.dp))
                    bar(Modifier.fillMaxWidth())
                    HomeContent(
                        state = state,
                        onSearch = { submit(it, false) },
                        onRemoveRecent = vm::removeRecent,
                        onClearRecents = vm::clearRecents,
                        onOpenBot = { openUrl(context, "${KobboApi.base}bot", toolbar) },
                    )
                }
            } else {
                ResultsList(
                    results = results,
                    header = {
                        Column(Modifier.padding(horizontal = 16.dp)) {
                            Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth().padding(top = 8.dp, bottom = 8.dp)) {
                                Logo(Modifier.weight(1f), small = true)
                                IconButton(onClick = { shareText(context, "${KobboApi.base}?q=${android.net.Uri.encode(results.query)}") }) {
                                    Icon(Icons.Default.Share, "Compartilhar busca")
                                }
                            }
                            bar(Modifier.fillMaxWidth())
                        }
                    },
                    onRetry = vm::retry,
                    onLoadMore = vm::loadMore,
                    onRefresh = vm::retry,
                    onStartAnswer = vm::startAnswer,
                    onOpen = { url -> openUrl(context, url, toolbar) },
                    onHit = { hit, i ->
                        vm.click(hit, i)
                        openUrl(context, hit.url, toolbar)
                    },
                    onSearch = { submit(it, false) },
                    onEntity = { label, id ->
                        field = TextFieldValue(label, TextRange(label.length))
                        ask = false
                        vm.search(label, false, entity = id)
                    },
                )
            }
        }
    }
}

@OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)
@Composable
private fun ResultsList(
    results: ResultsState,
    header: @Composable () -> Unit,
    onRetry: () -> Unit,
    onLoadMore: () -> Unit,
    onRefresh: () -> Unit,
    onStartAnswer: () -> Unit,
    onOpen: (String) -> Unit,
    onHit: (br.com.kobbo.search.data.Hit, Int) -> Unit,
    onSearch: (String) -> Unit,
    onEntity: (String, String) -> Unit,
) {
    val list = rememberLazyListState()
    // carrega a próxima página perto do fim
    val nearEnd by remember {
        derivedStateOf {
            val info = list.layoutInfo
            val last = info.visibleItemsInfo.lastOrNull()?.index ?: 0
            info.totalItemsCount > 0 && last >= info.totalItemsCount - 4
        }
    }
    LaunchedEffect(list, results.query) {
        snapshotFlow { nearEnd }.distinctUntilChanged().collect { if (it) onLoadMore() }
    }
    LaunchedEffect(results.query, results.ask) { list.scrollToItem(0) }

    val first = results.first
    PullToRefreshBox(isRefreshing = false, onRefresh = onRefresh, modifier = Modifier.fillMaxSize()) {
        LazyColumn(
            state = list,
            modifier = Modifier.fillMaxSize().widthIn(max = 720.dp).imePadding(),
            contentPadding = PaddingValues(bottom = 32.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            item(key = "header") { header() }
            if (results.loading) {
                item(key = "loading") {
                    Box(Modifier.fillMaxWidth().padding(48.dp), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
                }
            }
            results.error?.let { err ->
                item(key = "error") {
                    Column(Modifier.fillMaxWidth().padding(24.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                        Text(err, style = MaterialTheme.typography.bodyLarge)
                        Spacer(Modifier.height(12.dp))
                        Button(onClick = onRetry) { Text("Tentar de novo") }
                    }
                }
            }
            if (first != null) {
                first.corrected_from?.let { from ->
                    item(key = "fix") {
                        Box(Modifier.padding(horizontal = 16.dp)) {
                            Notice("Mostrando resultados para “${first.query}”. Nada encontrado para “$from”.")
                        }
                    }
                }
                if (first.corrected_from == null) {
                    first.did_you_mean?.let { dym ->
                        item(key = "dym") {
                            TextButton(onClick = { onSearch(dym) }, modifier = Modifier.padding(horizontal = 12.dp)) {
                                Text("Você quis dizer: $dym?")
                            }
                        }
                    }
                }
                first.entity?.let { p ->
                    item(key = "entity:${p.id}") {
                        Box(Modifier.padding(horizontal = 16.dp)) { EntityCard(p, results.summary, onOpen, onEntity) }
                    }
                }
                if (first.answer.enabled && first.hits.isNotEmpty()) {
                    item(key = "answer") {
                        Box(Modifier.padding(horizontal = 16.dp)) { AnswerCard(first.query, results.answer, onStartAnswer, onOpen) }
                    }
                }
                item(key = "count") {
                    Row(Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                        Text("NA WEB", style = LabelCaps, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.weight(1f))
                        if (first.total > 0) {
                            Text(
                                "Cerca de ${fmtInt(first.total)} · ${fmtSecs(first.took_ms)}",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }
                }
                if (results.hits.isEmpty()) {
                    item(key = "empty") {
                        Box(Modifier.padding(horizontal = 16.dp)) {
                            CardBox { Text("Nenhum resultado para “${first.query}”. Tente outras palavras ou menos termos.") }
                        }
                    }
                }
                itemsIndexed(results.hits, key = { _, h -> h.url }) { i, hit ->
                    Box(Modifier.padding(horizontal = 16.dp)) { HitItem(hit) { onHit(hit, i) } }
                    if (i == 4 && first.related.isNotEmpty()) {
                        Spacer(Modifier.height(10.dp))
                        Box(Modifier.padding(horizontal = 16.dp)) { RelatedCard(first.related, onSearch) }
                    }
                }
                if (results.hits.size in 1..4 && first.related.isNotEmpty()) {
                    item(key = "related") { Box(Modifier.padding(horizontal = 16.dp)) { RelatedCard(first.related, onSearch) } }
                }
                if (results.loadingMore) {
                    item(key = "more") {
                        Box(Modifier.fillMaxWidth().padding(16.dp), contentAlignment = Alignment.Center) {
                            CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 2.dp)
                        }
                    }
                }
            }
        }
    }
}
