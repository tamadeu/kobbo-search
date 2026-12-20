package br.com.kobbo.search.data

import android.annotation.SuppressLint
import android.content.Context
import android.location.Geocoder
import android.location.Location
import android.location.LocationManager
import androidx.core.content.ContextCompat
import androidx.core.location.LocationManagerCompat
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.Request
import java.util.Locale
import kotlin.coroutines.resume

/** Clima atual para o card da tela inicial. */
@Serializable
data class WeatherNow(
    val city: String,
    val tempC: Int,
    val humidity: Int,
    /** código WMO do Open-Meteo */
    val code: Int,
    val isDay: Boolean,
    val at: Long,
) {
    val label: String get() = wmoLabel(code)
}

@Serializable
private data class OmCurrent(
    val temperature_2m: Double = 0.0,
    val relative_humidity_2m: Int = 0,
    val weather_code: Int = 0,
    val is_day: Int = 1,
)

@Serializable
private data class OmResponse(val current: OmCurrent = OmCurrent())

/** Descrição curta do código WMO (https://open-meteo.com/en/docs). */
fun wmoLabel(code: Int): String = when (code) {
    0 -> "Céu limpo"
    1 -> "Quase limpo"
    2 -> "Parcialmente nublado"
    3 -> "Nublado"
    45, 48 -> "Neblina"
    51, 53, 55, 56, 57 -> "Garoa"
    61, 63, 66 -> "Chuva"
    65, 67 -> "Chuva forte"
    71, 73, 75, 77 -> "Neve"
    80, 81 -> "Pancadas de chuva"
    82 -> "Temporal"
    85, 86 -> "Neve"
    95, 96, 99 -> "Tempestade"
    else -> "—"
}

/**
 * Open-Meteo (sem chave, dados abertos) com a localização aproximada do aparelho. Guarda o
 * último resultado por 30 minutos para não consultar a cada abertura do app.
 */
class Weather(private val context: Context) {
    private val prefs = context.getSharedPreferences("kobbo", Context.MODE_PRIVATE)

    fun cached(): WeatherNow? = runCatching {
        KobboApi.json.decodeFromString<WeatherNow>(prefs.getString(KEY, null) ?: return null)
    }.getOrNull()

    fun hasPermission(): Boolean =
        ContextCompat.checkSelfPermission(context, android.Manifest.permission.ACCESS_COARSE_LOCATION) ==
            android.content.pm.PackageManager.PERMISSION_GRANTED

    /** Clima atual; `null` sem permissão, sem localização ou sem rede. */
    suspend fun load(force: Boolean = false): WeatherNow? {
        val c = cached()
        if (!force && c != null && System.currentTimeMillis() - c.at < MAX_AGE_MS) return c
        if (!hasPermission()) return c
        val loc = location() ?: return c
        return runCatching { fetch(loc) }.getOrNull()?.also {
            prefs.edit().putString(KEY, KobboApi.json.encodeToString(it)).apply()
        } ?: c
    }

    @SuppressLint("MissingPermission")
    private suspend fun location(): Location? {
        val lm = context.getSystemService(Context.LOCATION_SERVICE) as? LocationManager ?: return null
        val providers = listOf(LocationManager.NETWORK_PROVIDER, LocationManager.PASSIVE_PROVIDER, LocationManager.GPS_PROVIDER)
        val last = providers
            .mapNotNull { p -> runCatching { lm.getLastKnownLocation(p) }.getOrNull() }
            .maxByOrNull { it.time }
        if (last != null && System.currentTimeMillis() - last.time < 3 * 3600_000L) return last
        val provider = providers.firstOrNull { runCatching { lm.isProviderEnabled(it) }.getOrDefault(false) } ?: return last
        val fresh = withTimeoutOrNull(8_000) {
            suspendCancellableCoroutine<Location?> { cont ->
                val signal = androidx.core.os.CancellationSignal()
                cont.invokeOnCancellation { signal.cancel() }
                runCatching {
                    LocationManagerCompat.getCurrentLocation(lm, provider, signal, ContextCompat.getMainExecutor(context)) { l ->
                        if (cont.isActive) cont.resume(l)
                    }
                }.onFailure { if (cont.isActive) cont.resume(null) }
            }
        }
        return fresh ?: last
    }

    private suspend fun fetch(loc: Location): WeatherNow = withContext(Dispatchers.IO) {
        val url = "https://api.open-meteo.com/v1/forecast".toHttpUrl().newBuilder()
            .addQueryParameter("latitude", String.format(Locale.US, "%.3f", loc.latitude))
            .addQueryParameter("longitude", String.format(Locale.US, "%.3f", loc.longitude))
            .addQueryParameter("current", "temperature_2m,relative_humidity_2m,weather_code,is_day")
            .addQueryParameter("timezone", "auto")
            .build()
        val body = KobboApi.http.newCall(Request.Builder().url(url).build()).execute().use { r ->
            if (!r.isSuccessful) throw ApiException(r.code, "clima: HTTP ${r.code}")
            r.body?.string().orEmpty()
        }
        val cur = KobboApi.json.decodeFromString<OmResponse>(body).current
        WeatherNow(
            city = city(loc),
            tempC = Math.round(cur.temperature_2m).toInt(),
            humidity = cur.relative_humidity_2m,
            code = cur.weather_code,
            isDay = cur.is_day == 1,
            at = System.currentTimeMillis(),
        )
    }

    @Suppress("DEPRECATION")
    private fun city(loc: Location): String = runCatching {
        if (!Geocoder.isPresent()) return ""
        val a = Geocoder(context, Locale.forLanguageTag("pt-BR")).getFromLocation(loc.latitude, loc.longitude, 1)?.firstOrNull()
        a?.locality ?: a?.subAdminArea ?: a?.adminArea ?: ""
    }.getOrDefault("")

    companion object {
        private const val KEY = "weather"
        private const val MAX_AGE_MS = 30 * 60_000L
    }
}
