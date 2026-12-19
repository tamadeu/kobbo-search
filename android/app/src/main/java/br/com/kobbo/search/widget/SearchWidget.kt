package br.com.kobbo.search.widget

import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.Context
import android.content.Intent
import android.widget.RemoteViews
import br.com.kobbo.search.MainActivity
import br.com.kobbo.search.R

/** Barra de busca na tela inicial: toque abre o app com o teclado; o microfone abre a voz. */
class SearchWidget : AppWidgetProvider() {
    override fun onUpdate(context: Context, manager: AppWidgetManager, ids: IntArray) {
        val views = RemoteViews(context.packageName, R.layout.widget_search).apply {
            setOnClickPendingIntent(R.id.widget_root, pending(context, MainActivity.ACTION_SEARCH, 1))
            setOnClickPendingIntent(R.id.widget_text, pending(context, MainActivity.ACTION_SEARCH, 1))
            setOnClickPendingIntent(R.id.widget_mic, pending(context, MainActivity.ACTION_VOICE, 2))
        }
        ids.forEach { manager.updateAppWidget(it, views) }
    }

    private fun pending(context: Context, action: String, code: Int): PendingIntent =
        PendingIntent.getActivity(
            context,
            code,
            Intent(context, MainActivity::class.java)
                .setAction(action)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
}
