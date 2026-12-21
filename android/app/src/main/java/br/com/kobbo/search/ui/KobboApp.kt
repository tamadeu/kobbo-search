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
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.isImeVisible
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
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Home
import androidx.compose.material.icons.filled.Share
import androidx.compose.material.icons.outlined.AutoAwesome
import androidx.compose.material.icons.outlined.History
import androidx.compose.material.icons.outlined.Home
import androidx.compose.material.icons.outlined.Search
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.ui.draw.clip
import androidx.compose.material3.FilterChip
import androidx.compose.runtime.rememberCoroutineScope
import kotlinx.coroutines.launch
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
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import android.widget.Toast
import br.com.kobbo.search.data.Account
import br.com.kobbo.search.data.KobboApi
import kotlinx.coroutines.flow.distinctUntilChanged

/** Abas da barra de baixo que trocam de tela (Buscar e IA só focam a busca no início). */
enum class Tab { Home, History }

/** Pedido vindo de fora da tela: atalho, widget, "Compartilhar", seleção de texto. */
sealed interface Launch {
    data class Query(val text: String, val ask: Boolean = false) : Launch
    data class Focus(val ask: Boolean) : Launch
    data object Voice : Launch
}

@OptIn(ExperimentalLayoutApi::class)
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
    var tab by rememberSaveable { mutableStateOf(Tab.Home) }
    var filter by rememberSaveable { mutableStateOf<QuickFilter?>(null) }
    var editingName by remember { mutableStateOf(false) }
    val homeScroll = rememberScrollState()
    val scope = rememberCoroutineScope()
    var accountOpen by remember { mutableStateOf(false) }
    // volta do Custom Tab da Conta Kobbo
    val loginLauncher = rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) { r ->
        vm.onLoginResult(r.data)
    }
    fun signIn() {
        accountOpen = false
        scope.launch { vm.loginIntent()?.let { loginLauncher.launch(it) } }
    }
    LaunchedEffect(state.message) {
        state.message?.let {
            Toast.makeText(context, it, Toast.LENGTH_LONG).show()
            vm.messageShown()
        }
    }
    // o teclado decide se a barra de baixo aparece (o foco pode ficar no campo depois que o
    // teclado fecha, e a barra sumia)
    val imeVisible = WindowInsets.isImeVisible
    LaunchedEffect(imeVisible) {
        if (!imeVisible) focusManager.clearFocus()
    }
    val results = state.results
    val askEnabled = results?.first?.answer?.enabled ?: state.home?.answer_enabled ?: false

    fun submit(text: String, mode: Boolean = ask, f: QuickFilter? = filter) {
        var q = text.trim()
        if (q.isEmpty()) return
        // atalho de site: vai visível na busca (dá para ver e apagar)
        val site = f?.site
        if (site != null && !q.contains("site:", ignoreCase = true)) q = "$q site:$site"
        field = TextFieldValue(q, TextRange(q.length))
        ask = mode
        vm.search(q, mode, period = f?.period)
        focusManager.clearFocus()
        keyboard?.hide()
    }

    fun goHome() {
        vm.goHome()
        field = TextFieldValue("")
        filter = null
        tab = Tab.Home
    }

    /** Volta ao topo do início e abre o teclado na busca. */
    fun focusSearch(mode: Boolean) {
        if (results != null) goHome()
        tab = Tab.Home
        ask = mode
        scope.launch {
            // vindo dos resultados, o campo do início ainda vai ser montado
            kotlinx.coroutines.delay(60)
            homeScroll.animateScrollTo(0)
            runCatching { focus.requestFocus() }
            keyboard?.show()
        }
    }

    val locationPermission = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (granted) vm.loadWeather(force = true)
    }
    fun onWeather() {
        val w = state.weather
        when {
            w != null && w.city.isNotBlank() -> submit("previsão do tempo ${w.city}", false, null)
            state.weatherAllowed -> vm.loadWeather(force = true)
            else -> locationPermission.launch(android.Manifest.permission.ACCESS_COARSE_LOCATION)
        }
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
                goHome()
                ask = launch.ask
                focus.requestFocus()
                keyboard?.show()
            }
            Launch.Voice -> if (voiceAvailable) startVoice()
            null -> {}
        }
        if (launch != null) onLaunchHandled()
    }

    BackHandler(enabled = results != null || focused || tab != Tab.Home) {
        if (focused && state.suggestions.isNotEmpty()) {
            vm.clearSuggestions()
            focusManager.clearFocus()
        } else if (results != null) {
            goHome()
        } else if (focused) {
            focusManager.clearFocus()
        } else {
            tab = Tab.Home
        }
    }

    if (accountOpen) {
        AccountDialog(
            user = state.user,
            signingIn = state.signingIn,
            onSignIn = ::signIn,
            onSignOut = {
                accountOpen = false
                vm.signOut()
            },
            onManage = {
                accountOpen = false
                openUrl(context, Account.accountUrl, toolbar)
            },
            onEditName = {
                accountOpen = false
                editingName = true
            },
            onDismiss = { accountOpen = false },
        )
    }

    if ((state.askName && state.user == null) || editingName) {
        NameDialog(
            initial = state.name,
            onSave = {
                vm.setName(it)
                editingName = false
            },
            onDismiss = {
                if (state.askName) vm.dismissNameAsk()
                editingName = false
            },
        )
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
            onBack = if (results != null) ({ goHome() }) else null,
            showModes = results != null,
        )
    }

    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        Box(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing), contentAlignment = Alignment.TopCenter) {
            if (results == null) {
                Column(
                    Modifier.widthIn(max = 640.dp).fillMaxWidth().verticalScroll(homeScroll).padding(horizontal = 20.dp).imePadding(),
                ) {
                    if (tab == Tab.Home) {
                        HomeHeader(state.displayName, signedIn = state.user != null) { accountOpen = true }
                        Greeting(state.displayName)
                        bar(Modifier.fillMaxWidth())
                        HomeContent(
                            state = state,
                            askEnabled = askEnabled,
                            ask = ask,
                            filter = filter,
                            onToggleAsk = { ask = !ask },
                            onFilter = { f ->
                                if (field.text.isNotBlank()) {
                                    submit(field.text, ask, f)
                                } else {
                                    filter = if (filter == f) null else f
                                    focusSearch(ask)
                                }
                            },
                            onTryAi = { focusSearch(true) },
                            onSearch = { submit(it, false, null) },
                            onWeather = ::onWeather,
                            onOpenBot = { openUrl(context, "${KobboApi.base}bot", toolbar) },
                        )
                    } else {
                        HistoryContent(
                            recents = state.recents,
                            signedIn = state.user != null,
                            onSignIn = ::signIn,
                            onSearch = { submit(it, false, null) },
                            onRemove = vm::removeRecent,
                            onClear = vm::clearRecents,
                        )
                    }
                    Spacer(Modifier.height(84.dp))
                }
                if (!imeVisible) {
                    BottomNav(
                        tab = tab,
                        ask = ask,
                        askEnabled = askEnabled,
                        onHome = {
                            tab = Tab.Home
                            ask = false
                            scope.launch { homeScroll.animateScrollTo(0) }
                        },
                        onSearch = { focusSearch(false) },
                        onAi = { focusSearch(true) },
                        onHistory = { tab = Tab.History },
                        modifier = Modifier.align(Alignment.BottomCenter),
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
                            results.period?.let {
                                FilterChip(
                                    selected = true,
                                    onClick = { submit(results.query, results.ask, null) },
                                    label = { Text("Notícias da última semana") },
                                    trailingIcon = { Icon(Icons.Default.Close, "Tirar o filtro", Modifier.size(16.dp)) },
                                    shape = RoundedCornerShape(50),
                                    modifier = Modifier.padding(top = 8.dp),
                                )
                            }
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

/** Barra de baixo flutuante, como no layout. */
@Composable
private fun BottomNav(
    tab: Tab,
    ask: Boolean,
    askEnabled: Boolean,
    onHome: () -> Unit,
    onSearch: () -> Unit,
    onAi: () -> Unit,
    onHistory: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Surface(
        shape = RoundedCornerShape(28.dp),
        color = MaterialTheme.colorScheme.surfaceContainerLowest,
        shadowElevation = 8.dp,
        modifier = modifier.widthIn(max = 560.dp).fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
    ) {
        Row(Modifier.fillMaxWidth().height(58.dp).padding(horizontal = 6.dp), verticalAlignment = Alignment.CenterVertically) {
            NavItem("Início", if (tab == Tab.Home) Icons.Filled.Home else Icons.Outlined.Home, tab == Tab.Home && !ask, onHome, Modifier.weight(1f))
            NavItem("Buscar", Icons.Outlined.Search, false, onSearch, Modifier.weight(1f))
            if (askEnabled) NavItem("IA", Icons.Outlined.AutoAwesome, tab == Tab.Home && ask, onAi, Modifier.weight(1f))
            NavItem("Histórico", Icons.Outlined.History, tab == Tab.History, onHistory, Modifier.weight(1f))
        }
    }
}

@Composable
private fun NavItem(label: String, icon: androidx.compose.ui.graphics.vector.ImageVector, selected: Boolean, onClick: () -> Unit, modifier: Modifier) {
    val color = if (selected) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant
    Column(
        modifier
            .height(46.dp)
            .clip(RoundedCornerShape(23.dp))
            .background(if (selected) MaterialTheme.colorScheme.primaryContainer else androidx.compose.ui.graphics.Color.Transparent)
            .clickable(onClick = onClick),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        Icon(icon, null, Modifier.size(20.dp), tint = color)
        Spacer(Modifier.height(1.dp))
        Text(label, style = MaterialTheme.typography.labelMedium.copy(fontSize = 11.sp), color = color, maxLines = 1)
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
