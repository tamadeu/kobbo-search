package br.com.kobbo.search.data

import android.content.Context
import android.content.Intent
import android.net.Uri
import br.com.kobbo.search.BuildConfig
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import net.openid.appauth.AuthState
import net.openid.appauth.AuthorizationException
import net.openid.appauth.AuthorizationRequest
import net.openid.appauth.AuthorizationResponse
import net.openid.appauth.AuthorizationService
import net.openid.appauth.AuthorizationServiceConfiguration
import net.openid.appauth.ResponseTypeValues
import okhttp3.FormBody
import okhttp3.Request
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException

/** Quem entrou com a Conta Kobbo. */
data class AccountUser(val name: String, val email: String)

/**
 * Login com a Conta Kobbo pelo AppAuth: código de autorização com PKCE num Custom Tab,
 * app público `kobbo-search-android`, volta por `br.com.kobbo.search:/oauth2redirect`.
 *
 * Os tokens ficam no armazenamento privado do app (fora do backup do Android: ver
 * res/xml/backup_rules.xml). O access token dura 10 min e o refresh token é rotativo.
 */
class Account(context: Context) {
    private val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
    private val service = AuthorizationService(context.applicationContext)
    private var state: AuthState = prefs.getString(KEY_STATE, null)
        ?.let { runCatching { AuthState.jsonDeserialize(it) }.getOrNull() }
        ?: AuthState()

    val signedIn: Boolean get() = state.isAuthorized

    val user: AccountUser?
        get() = if (!signedIn) null else AccountUser(
            prefs.getString(KEY_NAME, "").orEmpty(),
            prefs.getString(KEY_EMAIL, "").orEmpty(),
        )

    private fun save() {
        prefs.edit().putString(KEY_STATE, state.jsonSerializeString()).apply()
    }

    private suspend fun config(): AuthorizationServiceConfiguration =
        state.authorizationServiceConfiguration ?: suspendCancellableCoroutine { cont ->
            AuthorizationServiceConfiguration.fetchFromIssuer(Uri.parse(BuildConfig.KOBBO_ISSUER)) { cfg, ex ->
                if (cfg != null) cont.resume(cfg) else cont.resumeWithException(ex ?: IllegalStateException("discovery"))
            }
        }

    /** Intent que abre a Conta Kobbo (Custom Tab). PKCE, state e nonce vêm do AppAuth. */
    suspend fun loginIntent(): Intent {
        val cfg = config()
        val req = AuthorizationRequest.Builder(cfg, CLIENT_ID, ResponseTypeValues.CODE, Uri.parse(REDIRECT_URI))
            .setScopes("openid", "profile", "email", "offline_access")
            .build()
        return service.getAuthorizationRequestIntent(req)
    }

    /** Volta do Custom Tab: troca o código pelos tokens. O AppAuth confere o ID token (emissor, app, validade, nonce). */
    suspend fun finishLogin(data: Intent?): AccountUser {
        data ?: throw IllegalStateException("login cancelado")
        val resp = AuthorizationResponse.fromIntent(data)
        val ex = AuthorizationException.fromIntent(data)
        if (resp == null) throw ex ?: IllegalStateException("login cancelado")
        val fresh = AuthState(resp, ex)
        val token = suspendCancellableCoroutine { cont ->
            service.performTokenRequest(resp.createTokenExchangeRequest()) { t, e ->
                if (t != null) cont.resume(t) else cont.resumeWithException(e ?: IllegalStateException("token"))
            }
        }
        fresh.update(token, null)
        state = fresh
        val claims = token.idToken?.let { fresh.parsedIdToken?.additionalClaims }.orEmpty()
        val name = claims["name"] as? String ?: ""
        val email = claims["email"] as? String ?: ""
        prefs.edit().putString(KEY_NAME, name).putString(KEY_EMAIL, email).apply()
        save()
        return AccountUser(name, email)
    }

    /**
     * Access token válido (renova se preciso). null sem conta, sem rede, ou quando a Conta Kobbo
     * recusa a renovação (sessão encerrada lá): nesse caso o login daqui também acaba.
     */
    suspend fun freshToken(): String? {
        if (!signedIn) return null
        return suspendCancellableCoroutine { cont ->
            state.performActionWithFreshTokens(service) { at, _, ex ->
                if (ex?.type == AuthorizationException.TYPE_OAUTH_TOKEN_ERROR) {
                    clearLocal()
                } else {
                    save()
                }
                cont.resume(at)
            }
        }
    }

    /** Sair: revoga o refresh token na Conta Kobbo (melhor esforço) e apaga tudo daqui. */
    suspend fun signOut() {
        val refresh = state.refreshToken
        val endpoint = state.authorizationServiceConfiguration?.discoveryDoc?.docJson?.optString("revocation_endpoint")
        clearLocal()
        if (refresh.isNullOrEmpty() || endpoint.isNullOrEmpty()) return
        withContext(Dispatchers.IO) {
            runCatching {
                val body = FormBody.Builder()
                    .add("token", refresh)
                    .add("token_type_hint", "refresh_token")
                    .add("client_id", CLIENT_ID)
                    .build()
                KobboApi.http.newCall(Request.Builder().url(endpoint).post(body).build()).execute().close()
            }
        }
    }

    private fun clearLocal() {
        state = AuthState()
        prefs.edit().clear().apply()
    }

    fun dispose() = service.dispose()

    companion object {
        const val CLIENT_ID = "kobbo-search-android"
        const val REDIRECT_URI = "br.com.kobbo.search:/oauth2redirect"
        private const val PREFS = "account"
        private const val KEY_STATE = "auth_state"
        private const val KEY_NAME = "name"
        private const val KEY_EMAIL = "email"

        /** Painel da Conta Kobbo (perfil, segurança, aparelhos). */
        val accountUrl: String get() = BuildConfig.KOBBO_ISSUER
    }
}
