# Kobbo Search para Android

App nativo em Kotlin + Jetpack Compose que usa a API pública (`/api/*`) de
search.kobbo.com.br.

- Busca com sugestões, modo **Perguntar** (resumo com IA em streaming, com fontes),
  ficha da entidade, buscas relacionadas e paginação contínua.
- **Busca por voz** (reconhecimento do Android, pt-BR).
- **Widget** de barra de busca e **atalhos** ao segurar o ícone (Buscar, Perguntar, Voz).
- **Busca pelo sistema**: aparece em "Compartilhar" e no menu ao selecionar texto.
- Resultados abrem no navegador do usuário (**Custom Tabs**).
- **Conta Kobbo** (toque no avatar): com a conta, o histórico fica sincronizado com o site e
  outros aparelhos; sem ela, as buscas recentes ficam só no aparelho (aba **Histórico**).
  Login pelo AppAuth (Custom Tab + PKCE, app público `kobbo-search-android`, volta por
  `br.com.kobbo.search:/oauth2redirect`). `KOBBO_ISSUER` muda o provedor no build.

### Tela inicial

- Saudação com o nome da Conta Kobbo, ou, sem conta, com o nome perguntado uma vez (fica no aparelho).
- **Atalhos**: Modo IA (resumo com IA), Notícias (só páginas da última semana), Governo
  (`site:gov.br`) e Wikipédia.
- **Clima** pelo Open-Meteo (dados abertos, sem chave) com a localização aproximada, pedida
  só quando a pessoa toca no card. Guardado por 30 minutos.
- Cards **Continuar** (última busca) e **Em alta** (buscas populares do servidor).
- **Explorar por tema**: fotos do Unsplash carregadas pela internet. Se a foto não carregar,
  o card fica com ícone e cor. O servidor pode trocar a lista com `$DATA_DIR/themes.json`:

  ```json
  [{"label": "Viagens", "query": "destinos de viagem no Brasil", "icon": "travel",
    "image": "https://…/foto.jpg"}]
  ```

  Ícones: `travel`, `food`, `tech`, `movies`, `learn`, `work`, `music`, `nature`, `home`,
  `sports`, `news`.

## Build

O CI (`.github/workflows/android.yml`) compila o APK em todo push na `main` que mexe em
`android/` (artefato do run) e publica uma release numa tag `android-v1.2.3`.

Localmente: abra a pasta `android/` no Android Studio (ele cria o Gradle wrapper), ou rode
`gradle assembleRelease` com o Gradle 8.14.

`KOBBO_API_BASE` muda o servidor (padrão `https://search.kobbo.com.br`).

## Assinatura

Para o APK poder ser atualizado por cima, todas as versões precisam da mesma chave. Crie uma
vez e guarde bem (perder a chave obriga a desinstalar para atualizar):

```bash
keytool -genkeypair -v -keystore kobbo.jks -alias kobbo -keyalg RSA -keysize 4096 -validity 10000
base64 -w0 kobbo.jks   # no macOS: base64 -i kobbo.jks
```

Secrets do repositório: `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEYSTORE_PASSWORD`,
`ANDROID_KEY_ALIAS`, `ANDROID_KEY_PASSWORD`. Sem eles, o APK sai com a chave de debug do runner.
