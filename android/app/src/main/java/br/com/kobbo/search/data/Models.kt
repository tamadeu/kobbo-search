package br.com.kobbo.search.data

import kotlinx.serialization.Serializable

// Espelham o JSON de /api/* do backend (backend/src/server.rs).

@Serializable
data class HomeResponse(
    val docs: Long = 0,
    val top: List<String> = emptyList(),
    val answer_enabled: Boolean = false,
    /** temas de "Explorar por tema" definidos no servidor (vazio = os do app) */
    val themes: List<Theme> = emptyList(),
)

/** Tema da tela inicial: `icon` é um nome conhecido pelo app (ver HomeScreen). */
@Serializable
data class Theme(
    val label: String,
    val query: String,
    val icon: String = "",
    val image: String = "",
)

@Serializable
data class Hit(
    val url: String,
    val host: String,
    val title: String = "",
    /** HTML com os termos em <b>, já escapado pelo backend */
    val snippet: String = "",
    /** fonte externa (ex.: "mojeek"); nulo = índice do Kobbo */
    val source: String? = null,
)

@Serializable
data class PanelPart(val text: String, val id: String? = null)

@Serializable
data class PanelRow(val label: String, val parts: List<PanelPart> = emptyList(), val sep: String = ", ")

@Serializable
data class PanelRef(val id: String, val label: String, val desc: String = "")

@Serializable
data class PanelLink(val url: String, val host: String)

@Serializable
data class Panel(
    val id: String,
    val label: String,
    val desc: String = "",
    val kind: String = "",
    val image: Boolean = false,
    val image_fit: String = "cover",
    val wiki_url: String = "",
    val wikidata_url: String = "",
    val rows: List<PanelRow> = emptyList(),
    val website: PanelLink? = null,
    val map_url: String? = null,
    val others: List<PanelRef> = emptyList(),
    val related: List<PanelRef> = emptyList(),
)

@Serializable
data class AnswerMode(val enabled: Boolean = false, val auto: Boolean = false)

@Serializable
data class SearchResponse(
    val query: String = "",
    val total: Long = 0,
    val offset: Int = 0,
    val took_ms: Long = 0,
    val hits: List<Hit> = emptyList(),
    val did_you_mean: String? = null,
    val corrected_from: String? = null,
    val page: Int = 1,
    val pages: Int = 1,
    val related: List<String> = emptyList(),
    val entity: Panel? = null,
    val answer: AnswerMode = AnswerMode(),
)

@Serializable
data class EntityImageCredit(
    val author: String = "",
    val license: String = "",
    val license_url: String? = null,
    val page: String = "",
)

@Serializable
data class EntitySummary(
    val extract: String? = null,
    val url: String? = null,
    val image: EntityImageCredit? = null,
)

@Serializable
data class AnswerSource(val n: Int, val url: String, val title: String? = null)
