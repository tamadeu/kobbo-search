# Kobbo Search para Android

App nativo em Kotlin + Jetpack Compose que usa a API pública (`/api/*`) de
search.kobbo.com.br.

- Busca com sugestões, modo **Perguntar** (resumo com IA em streaming, com fontes),
  ficha da entidade, buscas relacionadas e paginação contínua.
- **Busca por voz** (reconhecimento do Android, pt-BR).
- **Widget** de barra de busca e **atalhos** ao segurar o ícone (Buscar, Perguntar, Voz).
- **Busca pelo sistema**: aparece em "Compartilhar" e no menu ao selecionar texto.
- Resultados abrem no navegador do usuário (**Custom Tabs**).
- Buscas recentes ficam só no aparelho.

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
