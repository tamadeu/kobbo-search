package br.com.kobbo.search.data

import android.content.Context

/** Nome para a saudação: fica só neste aparelho. */
class Profile(context: Context) {
    private val prefs = context.getSharedPreferences("kobbo", Context.MODE_PRIVATE)

    var name: String
        get() = prefs.getString(KEY_NAME, "").orEmpty()
        set(v) {
            prefs.edit().putString(KEY_NAME, v.trim().take(40)).putBoolean(KEY_ASKED, true).apply()
        }

    /** Já perguntamos o nome uma vez (respondido ou dispensado). */
    var asked: Boolean
        get() = prefs.getBoolean(KEY_ASKED, false)
        set(v) {
            prefs.edit().putBoolean(KEY_ASKED, v).apply()
        }

    companion object {
        private const val KEY_NAME = "name"
        private const val KEY_ASKED = "name_asked"

        /** Primeiro nome, para "Olá, Talles". */
        fun firstName(name: String) = name.trim().split(Regex("\\s+")).firstOrNull().orEmpty()

        /** Iniciais para o avatar. */
        fun initials(name: String): String {
            val parts = name.trim().split(Regex("\\s+")).filter { it.isNotEmpty() }
            return when {
                parts.isEmpty() -> ""
                parts.size == 1 -> parts[0].take(1).uppercase()
                else -> (parts.first().take(1) + parts.last().take(1)).uppercase()
            }
        }
    }
}
