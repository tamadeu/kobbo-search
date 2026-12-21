//! Login com a Conta Kobbo (accounts.kobbo.com.br, OpenID Connect).
//!
//! Duas coisas usam este módulo:
//! - a área /admin: login pelo navegador (código de autorização + PKCE, app confidencial).
//!   Só entra quem tem o papel `admin` na Conta Kobbo e passou pela verificação em duas etapas.
//! - a API de conta (/api/me/*): valida o access token (JWT RS256) mandado pelo site e pelo
//!   app Android como `Authorization: Bearer`.
//!
//! Configuração (sem KOBBO_CLIENT_ID e KOBBO_CLIENT_SECRET, o admin fica desligado):
//!   KOBBO_ISSUER         https://accounts.kobbo.com.br
//!   KOBBO_CLIENT_ID      kobbo-search
//!   KOBBO_CLIENT_SECRET  segredo do app (mostrado uma vez no `client create`)
//!   PUBLIC_URL           https://search.kobbo.com.br (monta a redirect URI do admin)
//!   KOBBO_API_AUDIENCES  apps cujos tokens a API aceita (padrão: KOBBO_CLIENT_ID e kobbo-search-android)

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::RwLock;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, OnceCell};
use tracing::{info, warn};

/// Métodos de autenticação que contam como segunda etapa (RFC 8176).
const MFA_AMR: [&str; 3] = ["otp", "hwk", "mfa"];
/// O JWKS é recarregado depois disso, ou antes quando chega um `kid` desconhecido.
const JWKS_TTL: Duration = Duration::from_secs(600);
/// Intervalo mínimo entre recargas forçadas (um `kid` inventado não vira DoS no provedor).
const JWKS_MIN_REFRESH: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
pub struct AccountsConfig {
    pub issuer: String,
    pub client_id: String,
    pub client_secret: Option<String>,
    pub public_url: Option<String>,
    pub audiences: Vec<String>,
}

impl AccountsConfig {
    pub fn from_env() -> Self {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        let issuer = var("KOBBO_ISSUER")
            .unwrap_or_else(|| "https://accounts.kobbo.com.br".into())
            .trim_end_matches('/')
            .to_string();
        let client_id = var("KOBBO_CLIENT_ID").unwrap_or_else(|| "kobbo-search".into());
        let audiences = var("KOBBO_API_AUDIENCES")
            .map(|v| {
                v.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_else(|| vec![client_id.clone(), "kobbo-search-android".into()]);
        Self {
            issuer,
            client_id,
            client_secret: var("KOBBO_CLIENT_SECRET"),
            public_url: var("PUBLIC_URL").map(|u| u.trim_end_matches('/').to_string()),
            audiences,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct Discovery {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
}

#[derive(Deserialize)]
struct Jwks {
    keys: Vec<Jwk>,
}

#[derive(Deserialize)]
struct Jwk {
    kid: Option<String>,
    kty: String,
    #[serde(default)]
    n: String,
    #[serde(default)]
    e: String,
}

struct KeyCache {
    keys: HashMap<String, DecodingKey>,
    fetched: Option<Instant>,
}

/// Quem está logado, pelo ID token ou pelo access token.
#[derive(Debug, Clone)]
pub struct Identity {
    pub sub: String,
    pub name: Option<String>,
    pub email: Option<String>,
    pub roles: Vec<String>,
    pub amr: Vec<String>,
}

impl Identity {
    pub fn is_admin(&self) -> bool {
        self.roles.iter().any(|r| r == "admin")
    }
    pub fn has_mfa(&self) -> bool {
        self.amr.iter().any(|m| MFA_AMR.contains(&m.as_str()))
    }
}

#[derive(Deserialize)]
struct Claims {
    sub: String,
    #[serde(default)]
    nonce: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    roles: Vec<String>,
    #[serde(default)]
    amr: Vec<String>,
}

pub struct Accounts {
    pub cfg: AccountsConfig,
    http: reqwest::Client,
    discovery: OnceCell<Discovery>,
    keys: RwLock<KeyCache>,
    refresh_lock: Mutex<()>,
}

/// O que guardar entre o início do login e o callback.
pub struct PendingLogin {
    pub state: String,
    pub nonce: String,
    pub verifier: String,
    pub url: String,
}

impl Accounts {
    pub fn new(cfg: AccountsConfig) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .user_agent(concat!("KobboSearch/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("cliente HTTP");
        Self {
            cfg,
            http,
            discovery: OnceCell::new(),
            keys: RwLock::new(KeyCache {
                keys: HashMap::new(),
                fetched: None,
            }),
            refresh_lock: Mutex::new(()),
        }
    }

    /// O login do admin precisa do segredo do app e da URL pública.
    pub fn admin_ready(&self) -> bool {
        self.cfg.client_secret.is_some() && self.cfg.public_url.is_some()
    }

    pub fn admin_redirect_uri(&self) -> Option<String> {
        self.cfg
            .public_url
            .as_ref()
            .map(|u| format!("{u}/admin/auth/callback"))
    }

    async fn discovery(&self) -> Result<&Discovery> {
        self.discovery
            .get_or_try_init(|| async {
                let url = format!("{}/.well-known/openid-configuration", self.cfg.issuer);
                let d: Discovery = self
                    .http
                    .get(&url)
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await
                    .with_context(|| format!("discovery em {url}"))?;
                if d.issuer != self.cfg.issuer {
                    bail!("issuer do discovery ({}) difere de KOBBO_ISSUER", d.issuer);
                }
                Ok(d)
            })
            .await
    }

    /// URL de login e os valores a guardar até o callback.
    pub async fn start_login(&self) -> Result<PendingLogin> {
        let d = self.discovery().await?;
        let redirect = self
            .admin_redirect_uri()
            .context("defina PUBLIC_URL para o login do admin")?;
        let state = random_token();
        let nonce = random_token();
        let verifier = random_token();
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let mut url = url::Url::parse(&d.authorization_endpoint)?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &self.cfg.client_id)
            .append_pair("redirect_uri", &redirect)
            .append_pair("scope", "openid profile email roles")
            .append_pair("state", &state)
            .append_pair("nonce", &nonce)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256");
        Ok(PendingLogin {
            state,
            nonce,
            verifier,
            url: url.into(),
        })
    }

    /// Troca o código pelos tokens e devolve quem logou, já com o ID token validado.
    pub async fn finish_login(
        &self,
        code: &str,
        iss: Option<&str>,
        pending: &PendingLogin,
    ) -> Result<Identity> {
        let d = self.discovery().await?;
        // RFC 9207: o provedor diz quem respondeu; protege contra mix-up
        if let Some(iss) = iss
            && iss != d.issuer
        {
            bail!("resposta de outro provedor ({iss})");
        }
        let secret = self
            .cfg
            .client_secret
            .as_deref()
            .context("KOBBO_CLIENT_SECRET não definido")?;
        let redirect = self.admin_redirect_uri().context("PUBLIC_URL")?;
        #[derive(Deserialize)]
        struct TokenResponse {
            id_token: Option<String>,
        }
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "authorization_code")
            .append_pair("code", code)
            .append_pair("redirect_uri", &redirect)
            .append_pair("code_verifier", &pending.verifier)
            .finish();
        let resp = self
            .http
            .post(&d.token_endpoint)
            .basic_auth(&self.cfg.client_id, Some(secret))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(form)
            .send()
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            bail!("token endpoint respondeu {status}: {body}");
        }
        let t: TokenResponse = resp.json().await?;
        let id_token = t.id_token.context("resposta sem id_token")?;
        let claims = self
            .verify(&id_token, None, std::slice::from_ref(&self.cfg.client_id))
            .await?;
        if claims.nonce.as_deref() != Some(pending.nonce.as_str()) {
            bail!("nonce não confere");
        }
        Ok(claims.into())
    }

    /// Valida um access token da Conta Kobbo (para a API /api/me/*).
    pub async fn verify_access_token(&self, token: &str) -> Result<Identity> {
        Ok(self
            .verify(token, Some("at+jwt"), &self.cfg.audiences)
            .await?
            .into())
    }

    async fn verify(&self, token: &str, typ: Option<&str>, audiences: &[String]) -> Result<Claims> {
        let header = jsonwebtoken::decode_header(token)?;
        if header.alg != Algorithm::RS256 {
            bail!("algoritmo {:?} não aceito", header.alg);
        }
        if let Some(want) = typ
            && !header
                .typ
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case(want))
        {
            bail!("token do tipo errado");
        }
        let kid = header.kid.context("token sem kid")?;
        let key = self.key(&kid).await?;
        let mut v = Validation::new(Algorithm::RS256);
        v.set_issuer(&[&self.cfg.issuer]);
        v.set_audience(audiences);
        v.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        v.leeway = 30;
        Ok(jsonwebtoken::decode::<Claims>(token, &key, &v)?.claims)
    }

    async fn key(&self, kid: &str) -> Result<DecodingKey> {
        {
            let c = self.keys.read().unwrap();
            let fresh = c.fetched.is_some_and(|t| t.elapsed() < JWKS_TTL);
            if let Some(k) = c.keys.get(kid)
                && fresh
            {
                return Ok(k.clone());
            }
        }
        let _guard = self.refresh_lock.lock().await;
        // outra requisição pode ter recarregado enquanto esperávamos
        {
            let c = self.keys.read().unwrap();
            if let Some(k) = c.keys.get(kid) {
                let recent = c.fetched.is_some_and(|t| t.elapsed() < JWKS_TTL);
                if recent {
                    return Ok(k.clone());
                }
            } else if c.fetched.is_some_and(|t| t.elapsed() < JWKS_MIN_REFRESH) {
                bail!("chave {kid} desconhecida");
            }
        }
        let d = self.discovery().await?;
        let jwks: Jwks = match async {
            self.http
                .get(&d.jwks_uri)
                .send()
                .await?
                .error_for_status()?
                .json()
                .await
        }
        .await
        {
            Ok(j) => j,
            Err(e) => {
                // provedor fora do ar: segue com as chaves que já temos
                let e: reqwest::Error = e;
                warn!(erro = %e, "JWKS da Conta Kobbo indisponível");
                let c = self.keys.read().unwrap();
                return c
                    .keys
                    .get(kid)
                    .cloned()
                    .ok_or_else(|| anyhow!("JWKS indisponível: {e}"));
            }
        };
        let mut keys = HashMap::new();
        for k in jwks.keys {
            if k.kty != "RSA" {
                continue;
            }
            if let (Some(id), Ok(dk)) = (k.kid, DecodingKey::from_rsa_components(&k.n, &k.e)) {
                keys.insert(id, dk);
            }
        }
        info!(chaves = keys.len(), "JWKS da Conta Kobbo carregado");
        let found = keys.get(kid).cloned();
        *self.keys.write().unwrap() = KeyCache {
            keys,
            fetched: Some(Instant::now()),
        };
        found.ok_or_else(|| anyhow!("chave {kid} desconhecida"))
    }
}

impl From<Claims> for Identity {
    fn from(c: Claims) -> Self {
        Identity {
            sub: c.sub,
            name: c.name,
            email: c.email,
            roles: c.roles,
            amr: c.amr,
        }
    }
}

/// 256 bits aleatórios em base64url.
pub fn random_token() -> String {
    URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_random_and_urlsafe() {
        let a = random_token();
        let b = random_token();
        assert_ne!(a, b);
        assert_eq!(a.len(), 43);
        assert!(
            a.bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        );
    }

    #[test]
    fn identity_flags() {
        let id = Identity {
            sub: "u".into(),
            name: None,
            email: None,
            roles: vec!["admin".into()],
            amr: vec!["pwd".into(), "otp".into()],
        };
        assert!(id.is_admin() && id.has_mfa());
        let id = Identity {
            roles: vec![],
            amr: vec!["pwd".into()],
            ..id
        };
        assert!(!id.is_admin() && !id.has_mfa());
    }
}
