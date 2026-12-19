package br.com.kobbo.search.data

import android.content.Context
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString

/** Buscas recentes: ficam só neste aparelho. */
@Serializable
data class Recent(val q: String, val t: Long)

class Recents(context: Context) {
    private val prefs = context.getSharedPreferences("kobbo", Context.MODE_PRIVATE)

    fun load(): List<Recent> = runCatching {
        KobboApi.json.decodeFromString<List<Recent>>(prefs.getString(KEY, "[]")!!)
    }.getOrDefault(emptyList())

    fun add(q: String): List<Recent> {
        val list = (listOf(Recent(q.trim(), System.currentTimeMillis())) + load().filterNot { same(it.q, q) }).take(MAX)
        prefs.edit().putString(KEY, KobboApi.json.encodeToString(list)).apply()
        return list
    }

    fun remove(q: String): List<Recent> {
        val list = load().filterNot { same(it.q, q) }
        prefs.edit().putString(KEY, KobboApi.json.encodeToString(list)).apply()
        return list
    }

    fun clear() {
        prefs.edit().putString(KEY, "[]").apply()
    }

    companion object {
        private const val KEY = "recent"
        private const val MAX = 20
        fun same(a: String, b: String) = norm(a) == norm(b)
        private fun norm(s: String) = s.trim().lowercase().replace(Regex("\\s+"), " ")
    }
}
