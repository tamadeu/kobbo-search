package br.com.kobbo.search.ui

import android.app.Application
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import android.content.Intent
import br.com.kobbo.search.data.Account
import br.com.kobbo.search.data.AccountUser
import br.com.kobbo.search.data.AnswerEvent
import br.com.kobbo.search.data.AnswerSource
import br.com.kobbo.search.data.ApiException
import br.com.kobbo.search.data.EntitySummary
import br.com.kobbo.search.data.Hit
import br.com.kobbo.search.data.HomeResponse
import br.com.kobbo.search.data.KobboApi
import br.com.kobbo.search.data.Profile
import br.com.kobbo.search.data.Recent
import br.com.kobbo.search.data.Weather
import br.com.kobbo.search.data.WeatherNow
import br.com.kobbo.search.data.Recents
import br.com.kobbo.search.data.SearchResponse
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

data class AnswerState(
    val started: Boolean = false,
    val loading: Boolean = false,
    val text: String = "",
    val sources: List<AnswerSource> = emptyList(),
    val error: String? = null,
)

data class ResultsState(
    val query: String,
    val ask: Boolean,
    /** filtro de período (dia, semana, mes, ano) */
    val period: String? = null,
    /** primeira página (ficha, correção, relacionadas, modo do resumo) */
    val first: SearchResponse? = null,
    val hits: List<Hit> = emptyList(),
    val page: Int = 0,
    val pages: Int = 1,
    val loading: Boolean = true,
    val loadingMore: Boolean = false,
    val error: String? = null,
    val answer: AnswerState = AnswerState(),
    val summary: EntitySummary? = null,
) {
    val canLoadMore get() = !loading && !loadingMore && error == null && page in 1 until pages
}

data class UiState(
    val home: HomeResponse? = null,
    val homeError: String? = null,
    val recents: List<Recent> = emptyList(),
    val results: ResultsState? = null,
    val suggestions: List<String> = emptyList(),
    /** nome para a saudação (vazio = só "Olá") */
    val name: String = "",
    /** mostrar a pergunta do nome (só na primeira vez) */
    val askName: Boolean = false,
    val weather: WeatherNow? = null,
    val weatherLoading: Boolean = false,
    val weatherAllowed: Boolean = false,
    /** quem entrou com a Conta Kobbo (null = sem conta: histórico só no aparelho) */
    val user: AccountUser? = null,
    /** login em andamento (Custom Tab aberto ou trocando o código) */
    val signingIn: Boolean = false,
    /** aviso curto (ex.: falha no login) */
    val message: String? = null,
) {
    /** Nome da saudação: o da conta, senão o digitado no aparelho. */
    val displayName: String get() = user?.name?.takeIf { it.isNotBlank() } ?: name
}

class SearchViewModel(app: Application) : AndroidViewModel(app) {
    private val recentsStore = Recents(app)
    private val profile = Profile(app)
    private val weatherStore = Weather(app)
    private val account = Account(app)
    private val _state = MutableStateFlow(
        UiState(
            user = account.user,
            recents = recentsStore.load(),
            name = profile.name,
            askName = !profile.asked,
            weather = weatherStore.cached(),
            weatherAllowed = weatherStore.hasPermission(),
        ),
    )
    val state: StateFlow<UiState> = _state

    private var searchJob: Job? = null
    private var answerJob: Job? = null
    private var suggestJob: Job? = null
    private var summaryJob: Job? = null

    init {
        loadHome()
        if (weatherStore.hasPermission()) loadWeather()
        if (account.signedIn) syncHistory()
    }

    override fun onCleared() {
        account.dispose()
    }

    // ---------------- Conta Kobbo ----------------

    /** Intent do login (Custom Tab); null se a Conta Kobbo não respondeu. */
    suspend fun loginIntent(): Intent? {
        _state.update { it.copy(signingIn = true, message = null) }
        return runCatching { account.loginIntent() }
            .onFailure { _state.update { it.copy(signingIn = false, message = "Não deu para abrir a Conta Kobbo. Confira a internet.") } }
            .getOrNull()
    }

    fun onLoginResult(data: Intent?) {
        viewModelScope.launch {
            runCatching { account.finishLogin(data) }
                .onSuccess { u ->
                    _state.update { it.copy(user = u, signingIn = false) }
                    syncHistory()
                }
                .onFailure {
                    val cancelled = data == null
                    _state.update { s ->
                        s.copy(signingIn = false, message = if (cancelled) null else "Não deu para entrar. Tente de novo.")
                    }
                }
        }
    }

    fun signOut() {
        viewModelScope.launch {
            account.signOut()
            _state.update { it.copy(user = null, recents = recentsStore.load()) }
        }
    }

    fun messageShown() = _state.update { it.copy(message = null) }

    /**
     * Com conta: leva as buscas deste aparelho para a conta (uma vez) e mostra o histórico de lá.
     * Sem rede, fica a lista que já está na tela.
     */
    private fun syncHistory() {
        viewModelScope.launch {
            val token = account.freshToken() ?: return@launch signedOutIfNeeded()
            runCatching {
                val local = recentsStore.load()
                if (local.isNotEmpty()) {
                    KobboApi.historyMerge(token, local).also { recentsStore.clear() }
                } else {
                    KobboApi.history(token)
                }
            }.onSuccess { list -> _state.update { it.copy(recents = list) } }
        }
    }

    /** A conta pode ter saído (renovação recusada): volta ao histórico do aparelho. */
    private fun signedOutIfNeeded() {
        if (!account.signedIn && _state.value.user != null) {
            _state.update { it.copy(user = null, recents = recentsStore.load()) }
        }
    }

    /** Executa no histórico da conta; devolve false se não há conta (aí vale o do aparelho). */
    private fun withAccount(op: suspend (String) -> List<Recent>): Boolean {
        if (!account.signedIn) return false
        viewModelScope.launch {
            val token = account.freshToken() ?: return@launch signedOutIfNeeded()
            runCatching { op(token) }.onSuccess { list -> _state.update { it.copy(recents = list) } }
        }
        return true
    }

    fun setName(name: String) {
        profile.name = name
        _state.update { it.copy(name = profile.name, askName = false) }
    }

    fun dismissNameAsk() {
        profile.asked = true
        _state.update { it.copy(askName = false) }
    }

    /** Clima do card da tela inicial (depois da permissão de localização). */
    fun loadWeather(force: Boolean = false) {
        if (_state.value.weatherLoading) return
        _state.update { it.copy(weatherLoading = true, weatherAllowed = weatherStore.hasPermission()) }
        viewModelScope.launch {
            val w = runCatching { weatherStore.load(force) }.getOrNull()
            _state.update { it.copy(weather = w ?: it.weather, weatherLoading = false) }
        }
    }

    fun loadHome() {
        viewModelScope.launch {
            runCatching { KobboApi.home() }
                .onSuccess { h -> _state.update { it.copy(home = h, homeError = null) } }
                .onFailure { e -> _state.update { it.copy(homeError = friendly(e)) } }
        }
    }

    /** Nova busca (ou a mesma com outro modo). `entity` força a ficha de uma entidade. */
    fun search(raw: String, ask: Boolean, entity: String? = null, period: String? = null) {
        val q = raw.trim()
        if (q.isEmpty()) return
        searchJob?.cancel()
        answerJob?.cancel()
        summaryJob?.cancel()
        _state.update { it.copy(results = ResultsState(query = q, ask = ask, period = period), suggestions = emptyList()) }
        searchJob = viewModelScope.launch {
            runCatching { KobboApi.search(q, 1, ask, entity, period) }
                .onSuccess { r ->
                    if (r.hits.isNotEmpty() && !withAccount { KobboApi.historyAdd(it, q) }) {
                        _state.update { it.copy(recents = recentsStore.add(q)) }
                    }
                    updateResults { it.copy(first = r, hits = r.hits, page = r.page, pages = r.pages, loading = false) }
                    if (r.answer.enabled && r.hits.isNotEmpty() && r.answer.auto) startAnswer()
                    r.entity?.let { loadSummary(it.id) }
                }
                .onFailure { e -> updateResults { it.copy(loading = false, error = friendly(e)) } }
        }
    }

    fun retry() {
        val r = _state.value.results ?: return
        search(r.query, r.ask, period = r.period)
    }

    fun loadMore() {
        val r = _state.value.results ?: return
        if (!r.canLoadMore) return
        updateResults { it.copy(loadingMore = true) }
        viewModelScope.launch {
            runCatching { KobboApi.search(r.query, r.page + 1, r.ask, period = r.period) }
                .onSuccess { next ->
                    updateResults { cur ->
                        val seen = cur.hits.mapTo(HashSet()) { h -> h.url }
                        cur.copy(
                            hits = cur.hits + next.hits.filter { h -> h.url !in seen },
                            page = next.page,
                            pages = next.pages,
                            loadingMore = false,
                        )
                    }
                }
                .onFailure { updateResults { it.copy(loadingMore = false) } }
        }
    }

    fun startAnswer() {
        val r = _state.value.results ?: return
        answerJob?.cancel()
        updateResults { it.copy(answer = AnswerState(started = true, loading = true)) }
        answerJob = viewModelScope.launch {
            KobboApi.answer(r.query).collect { ev ->
                updateResults { cur ->
                    val a = cur.answer
                    cur.copy(
                        answer = when (ev) {
                            is AnswerEvent.Sources -> a.copy(sources = ev.list)
                            is AnswerEvent.Delta -> a.copy(text = a.text + ev.text)
                            AnswerEvent.Done -> a.copy(loading = false)
                            is AnswerEvent.Failed -> a.copy(loading = false, error = if (a.text.isEmpty()) ev.message else null)
                        },
                    )
                }
            }
            updateResults { it.copy(answer = it.answer.copy(loading = false)) }
        }
    }

    private fun loadSummary(id: String) {
        summaryJob = viewModelScope.launch {
            val s = runCatching { KobboApi.entitySummary(id) }.getOrNull()
            updateResults { if (it.first?.entity?.id == id) it.copy(summary = s) else it }
        }
    }

    fun onQueryTyping(text: String) {
        suggestJob?.cancel()
        if (text.trim().length < 2) {
            _state.update { it.copy(suggestions = emptyList()) }
            return
        }
        suggestJob = viewModelScope.launch {
            delay(150)
            val list = KobboApi.suggest(text.trim())
            _state.update { it.copy(suggestions = list) }
        }
    }

    fun clearSuggestions() {
        suggestJob?.cancel()
        _state.update { it.copy(suggestions = emptyList()) }
    }

    fun click(hit: Hit, index: Int) {
        val q = _state.value.results?.query ?: return
        KobboApi.click(q, hit.url, index + 1)
    }

    fun goHome() {
        searchJob?.cancel()
        answerJob?.cancel()
        summaryJob?.cancel()
        if (account.signedIn) {
            _state.update { it.copy(results = null, suggestions = emptyList()) }
            syncHistory()
        } else {
            _state.update { it.copy(results = null, suggestions = emptyList(), recents = recentsStore.load()) }
        }
        if (_state.value.home == null) loadHome()
    }

    fun removeRecent(q: String) {
        // some da tela na hora; a conta confirma em seguida
        _state.update { s -> s.copy(recents = s.recents.filterNot { Recents.same(it.q, q) }) }
        if (!withAccount { KobboApi.historyDelete(it, q) }) {
            _state.update { it.copy(recents = recentsStore.remove(q)) }
        }
    }

    fun clearRecents() {
        _state.update { it.copy(recents = emptyList()) }
        if (!withAccount { KobboApi.historyDelete(it, null) }) recentsStore.clear()
    }

    private fun updateResults(f: (ResultsState) -> ResultsState) =
        _state.update { s -> s.results?.let { s.copy(results = f(it)) } ?: s }

    private fun friendly(e: Throwable): String = when {
        e is ApiException && e.status == 429 -> "Muitas buscas em pouco tempo. Espere alguns segundos e tente de novo."
        e is ApiException -> "A busca está indisponível agora (HTTP ${e.status}). Tente de novo em instantes."
        else -> "Sem conexão com o Kobbo. Confira a internet e tente de novo."
    }
}
