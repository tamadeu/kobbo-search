//! Cliente S3 (RustFS) compartilhado: WARCs e backups.

use anyhow::{Context, Result};
use futures::{StreamExt, TryStreamExt};
use object_store::{
    ObjectMeta, ObjectStore, ObjectStoreExt, PutPayload, WriteMultipart, aws::AmazonS3Builder,
    path::Path as ObjPath,
};
use std::path::Path;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tracing::warn;

use crate::config::S3Config;

pub type Store = Arc<dyn ObjectStore>;

/// Cliente S3 a partir da configuração. `None` se não houver endpoint/chaves.
pub fn client(c: &S3Config) -> Result<Option<Store>> {
    let Some(endpoint) = c.s3_endpoint.as_deref().filter(|e| !e.is_empty()) else {
        return Ok(None);
    };
    let (Some(key), Some(secret)) = (
        c.s3_access_key.clone().filter(|k| !k.is_empty()),
        c.s3_secret_key.clone().filter(|k| !k.is_empty()),
    ) else {
        warn!("S3_ENDPOINT definido mas S3_ACCESS_KEY/S3_SECRET_KEY vazios: S3 desativado");
        return Ok(None);
    };
    let s3 = AmazonS3Builder::new()
        .with_endpoint(endpoint)
        .with_bucket_name(&c.s3_bucket)
        .with_region(&c.s3_region)
        .with_access_key_id(key)
        .with_secret_access_key(secret)
        .with_virtual_hosted_style_request(false)
        .with_allow_http(endpoint.starts_with("http://"))
        .build()
        .context("configurando cliente S3")?;
    Ok(Some(Arc::new(s3)))
}

/// Envia um arquivo do disco (multipart, em pedaços de 16 MB). Retorna os bytes enviados.
pub async fn upload_file(store: &Store, key: &str, path: &Path) -> Result<u64> {
    let key = ObjPath::from(key);
    let size = tokio::fs::metadata(path).await?.len();
    if size < 8 * 1024 * 1024 {
        // arquivos pequenos: um PUT só (mais rápido e funciona com arquivo vazio)
        let data = tokio::fs::read(path).await?;
        store.put(&key, PutPayload::from(data)).await?;
        return Ok(size);
    }
    let upload = store.put_multipart(&key).await?;
    let mut writer = WriteMultipart::new_with_chunk_size(upload, 16 * 1024 * 1024);
    let mut file = tokio::fs::File::open(path).await?;
    let mut buf = vec![0u8; 8 * 1024 * 1024];
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        writer.wait_for_capacity(4).await?;
        writer.write(&buf[..n]);
    }
    writer.finish().await?;
    Ok(size)
}

pub async fn put_bytes(store: &Store, key: &str, data: Vec<u8>) -> Result<()> {
    store
        .put(&ObjPath::from(key), PutPayload::from(data))
        .await?;
    Ok(())
}

pub async fn get_bytes(store: &Store, key: &str) -> Result<Vec<u8>> {
    Ok(store
        .get(&ObjPath::from(key))
        .await?
        .bytes()
        .await?
        .to_vec())
}

/// Baixa um objeto para `dest` (arquivo temporário + rename). Retorna os bytes.
pub async fn download_file(store: &Store, key: &str, dest: &Path) -> Result<u64> {
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let tmp = dest.with_extension("download");
    let mut file = tokio::fs::File::create(&tmp).await?;
    let mut stream = store.get(&ObjPath::from(key)).await?.into_stream();
    let mut total = 0u64;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        total += chunk.len() as u64;
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    drop(file);
    tokio::fs::rename(&tmp, dest).await?;
    Ok(total)
}

pub async fn list(store: &Store, prefix: &str) -> Result<Vec<ObjectMeta>> {
    let p = ObjPath::from(prefix);
    Ok(store.list(Some(&p)).try_collect().await?)
}

/// Remove todos os objetos sob o prefixo. Retorna quantos.
pub async fn delete_prefix(store: &Store, prefix: &str) -> Result<usize> {
    let objs = list(store, prefix).await?;
    for o in &objs {
        store.delete(&o.location).await?;
    }
    Ok(objs.len())
}
