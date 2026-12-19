package br.com.kobbo.search

import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import br.com.kobbo.search.ui.KobboApp
import br.com.kobbo.search.ui.KobboTheme
import br.com.kobbo.search.ui.Launch
import br.com.kobbo.search.ui.SearchViewModel

class MainActivity : ComponentActivity() {
    private val vm: SearchViewModel by viewModels()
    private var launch by mutableStateOf<Launch?>(null)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        if (savedInstanceState == null) launch = launchFrom(intent)
        setContent {
            KobboTheme {
                KobboApp(vm, launch, onLaunchHandled = { launch = null })
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        launch = launchFrom(intent)
    }

    companion object {
        const val ACTION_SEARCH = "br.com.kobbo.search.action.SEARCH"
        const val ACTION_ASK = "br.com.kobbo.search.action.ASK"
        const val ACTION_VOICE = "br.com.kobbo.search.action.VOICE"

        /** Traduz o intent (atalho, widget, compartilhar, seleção de texto) num pedido para a tela. */
        fun launchFrom(intent: Intent?): Launch? {
            intent ?: return null
            fun text(s: CharSequence?) = s?.toString()?.trim()?.take(300)?.takeIf { it.isNotEmpty() }
            return when (intent.action) {
                Intent.ACTION_SEND -> text(intent.getCharSequenceExtra(Intent.EXTRA_TEXT))?.let { Launch.Query(it) }
                Intent.ACTION_PROCESS_TEXT -> text(intent.getCharSequenceExtra(Intent.EXTRA_PROCESS_TEXT))?.let { Launch.Query(it) }
                Intent.ACTION_WEB_SEARCH, Intent.ACTION_SEARCH ->
                    text(intent.getStringExtra(android.app.SearchManager.QUERY))?.let { Launch.Query(it) } ?: Launch.Focus(false)
                ACTION_SEARCH -> Launch.Focus(ask = false)
                ACTION_ASK -> Launch.Focus(ask = true)
                ACTION_VOICE -> Launch.Voice
                else -> null
            }
        }
    }
}
