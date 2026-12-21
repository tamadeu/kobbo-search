package br.com.kobbo.search.data

import br.com.kobbo.search.BuildConfig
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.callbackFlow
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.put
import okhttp3.Call
import okhttp3.Callback
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response
import okhttp3.sse.EventSource
import okhttp3.sse.EventSourceListener
import okhttp3.sse.EventSources
import java.io.IOException
import java.util.concurrent.TimeUnit

/** Erro de HTTP do backend (429 = limite de uso). */
class ApiException(val status: Int, message: String) : IOException(message)

/** Eventos do resumo com IA (SSE de /api/answer). */
sealed interface AnswerEvent {
    data class Sources(val list: List<AnswerSource>) : AnswerEvent
    data class Delta(val text: String) : AnswerEvent
    data object Done : AnswerEvent
    data class Failed(val message: String) : AnswerEvent
}

object KobboApi {
    val base: HttpUrl = BuildConfig.API_BASE.toHttpUrl()
    private val userAgent = "KobboSearchAndroid/${BuildConfig.VERSION_NAME}"

    val json = Json { ignoreUnknownKeys = true; coerceInputValues = true; explicitNulls = false }

    val http: OkHttpClient = OkHttpClient.Builder()
        .connectTimeout(10, TimeUnit.SECONDS)
        .readTimeout(20, TimeUnit.SECONDS)
        .addInterceptor { chain ->
            chain.proceed(chain.request().newBuilder().header("User-Agent", userAgent).build())
        }
        .build()

    /** Cliente do streaming: sem limite de leitura enquanto a IA escreve. */
    private val streamHttp: OkHttpClient = http.newBuilder().readTimeout(0, TimeUnit.SECONDS).build()

    private fun url(path: String, vararg params: Pair<String, String?>): HttpUrl =
        base.newBuilder().addPathSegments(path.trimStart('/')).apply {
            params.forEach { (k, v) -> if (v != null) addQueryParameter(k, v) }
        }.build()

    private suspend fun get(url: HttpUrl): String = withContext(Dispatchers.IO) {
        http.newCall(Request.Builder().url(url).build()).execute().use { r ->
            if (!r.isSuccessful) throw ApiException(r.code, "HTTP ${r.code}")
            r.body?.string().orEmpty()
        }
    }

    suspend fun home(): HomeResponse = json.decodeFromString(get(url("api/home")))

    suspend fun search(q: String, page: Int = 1, ask: Boolean = false, entity: String? = null, period: String? = null): SearchResponse =
        json.decodeFromString(
            get(
                url(
                    "api/search",
                    "q" to q,
                    "page" to page.takeIf { it > 1 }?.toString(),
                    "ia" to if (ask) "1" else null,
                    "e" to entity,
                    "when" to period,
                ),
            ),
        )

    suspend fun suggest(q: String): List<String> =
        runCatching { json.decodeFromString<List<String>>(get(url("api/suggest", "q" to q))) }.getOrDefault(emptyList())

    /** Resumo da Wikipedia e crédito da imagem; null quando não há (204). */
    suspend fun entitySummary(id: String): EntitySummary? = withContext(Dispatchers.IO) {
        http.newCall(Request.Builder().url(url("api/entity/summary", "id" to id)).build()).execute().use { r ->
            if (r.code != 200) null else runCatching { json.decodeFromString<EntitySummary>(r.body!!.string()) }.getOrNull()
        }
    }

    // ---------------- histórico da Conta Kobbo (/api/me/history) ----------------

    @kotlinx.serialization.Serializable
    private data class HistoryResponse(val items: List<Recent> = emptyList())

    private suspend fun account(token: String, req: Request.Builder): List<Recent> = withContext(Dispatchers.IO) {
        http.newCall(req.header("Authorization", "Bearer $token").build()).execute().use { r ->
            if (!r.isSuccessful) throw ApiException(r.code, "HTTP ${r.code}")
            json.decodeFromString<HistoryResponse>(r.body?.string().orEmpty()).items
        }
    }

    private val jsonType = "application/json".toMediaType()

    suspend fun history(token: String): List<Recent> =
        account(token, Request.Builder().url(url("api/me/history")))

    suspend fun historyAdd(token: String, q: String): List<Recent> {
        val body = buildJsonObject { put("q", q) }.toString().toRequestBody(jsonType)
        return account(token, Request.Builder().url(url("api/me/history")).post(body))
    }

    /** Leva as buscas deste aparelho para a conta. */
    suspend fun historyMerge(token: String, items: List<Recent>): List<Recent> {
        val body = buildJsonObject { put("items", json.encodeToJsonElement(items)) }.toString().toRequestBody(jsonType)
        return account(token, Request.Builder().url(url("api/me/history")).post(body))
    }

    /** Remove uma busca; sem `q`, apaga o histórico todo. */
    suspend fun historyDelete(token: String, q: String?): List<Recent> =
        account(token, Request.Builder().url(url("api/me/history", "q" to q)).delete())

    fun entityImageUrl(id: String): String = url("api/entity/image/$id").toString()

    /** Registra o clique (reforço por cliques no ranking). Falha em silêncio. */
    fun click(q: String, resultUrl: String, pos: Int) {
        val body = buildJsonObject {
            put("q", q)
            put("url", resultUrl)
            put("pos", pos)
        }.toString().toRequestBody("application/json".toMediaType())
        http.newCall(Request.Builder().url(url("api/click")).post(body).build()).enqueue(object : Callback {
            override fun onFailure(call: Call, e: IOException) {}
            override fun onResponse(call: Call, response: Response) = response.close()
        })
    }

    /** Streaming do resumo com IA. Fechar o Flow cancela a conexão. */
    fun answer(q: String): Flow<AnswerEvent> = callbackFlow {
        val req = Request.Builder().url(url("api/answer", "q" to q)).header("Accept", "text/event-stream").build()
        val listener = object : EventSourceListener() {
            override fun onEvent(eventSource: EventSource, id: String?, type: String?, data: String) {
                val ev = when (type) {
                    "sources" -> AnswerEvent.Sources(runCatching { json.decodeFromString<List<AnswerSource>>(data) }.getOrDefault(emptyList()))
                    "delta" -> AnswerEvent.Delta(data)
                    "done" -> AnswerEvent.Done
                    "error" -> AnswerEvent.Failed(data.ifBlank { "Não foi possível gerar o resumo agora." })
                    else -> null
                }
                if (ev != null) trySend(ev)
                if (ev is AnswerEvent.Done || ev is AnswerEvent.Failed) close()
            }

            override fun onFailure(eventSource: EventSource, t: Throwable?, response: Response?) {
                val msg = when (response?.code) {
                    429 -> "Muitos resumos em pouco tempo. Tente de novo daqui a pouco."
                    null -> "Sem conexão com o Kobbo agora."
                    else -> "Não foi possível gerar o resumo agora."
                }
                trySend(AnswerEvent.Failed(msg))
                close()
            }

            override fun onClosed(eventSource: EventSource) {
                close()
            }
        }
        val source = EventSources.createFactory(streamHttp).newEventSource(req, listener)
        awaitClose { source.cancel() }
    }
}
