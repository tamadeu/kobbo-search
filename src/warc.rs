//! Gravação de respostas HTTP em arquivos WARC 1.1 (.warc.gz) e envio para o RustFS (S3).
//!
//! Cada registro é um membro gzip separado, então um arquivo pode ser lido a partir de
//! qualquer offset gravado em `PageMeta.warc_offset`.
//!
//! Layout local em `$DATA_DIR/warc`:
//!   open/   arquivo sendo escrito agora
//!   ready/  arquivos fechados aguardando upload (apagados após o envio)

use anyhow::{Context, Result};
use flate2::{Compression, write::GzEncoder};
use object_store::{
    ObjectStore, ObjectStoreExt, WriteMultipart, aws::AmazonS3Builder, path::Path as ObjPath,
};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::io::AsyncReadExt;
use tracing::{error, info, warn};

use crate::config::S3Config;

pub struct WarcResponse<'a> {
    pub url: &'a str,
    pub status: u16,
    pub reason: &'a str,
    pub headers: &'a reqwest::header::HeaderMap,
    pub body: &'a [u8],
    pub remote_ip: Option<std::net::IpAddr>,
}

struct OpenFile {
    name: String,
    path: PathBuf,
    out: BufWriter<File>,
    offset: u64,
}

pub struct WarcWriter {
    open_dir: PathBuf,
    ready_dir: PathBuf,
    rotate_bytes: u64,
    software: String,
    current: Mutex<Option<OpenFile>>,
    uploader: Option<Uploader>,
}

impl WarcWriter {
    pub fn new(base: &Path, rotate_bytes: u64, s3: &S3Config, software: String) -> Result<Self> {
        let open_dir = base.join("open");
        let ready_dir = base.join("ready");
        fs::create_dir_all(&open_dir)?;
        fs::create_dir_all(&ready_dir)?;

        // Arquivos que ficaram abertos numa execução anterior viram "prontos".
        for entry in fs::read_dir(&open_dir)? {
            let p = entry?.path();
            if let Some(name) = p.file_name() {
                fs::rename(&p, ready_dir.join(name))?;
            }
        }

        let uploader = Uploader::from_config(s3)?;
        if uploader.is_none() {
            warn!(
                "S3_ENDPOINT não configurado: WARCs ficarão só em {}",
                ready_dir.display()
            );
        }
        Ok(Self {
            open_dir,
            ready_dir,
            rotate_bytes,
            software,
            current: Mutex::new(None),
            uploader,
        })
    }

    /// Envia tudo que estiver em `ready/` (chamado no início e após cada rotação).
    pub fn upload_pending(&self) {
        let Some(up) = self.uploader.clone() else {
            return;
        };
        let ready = self.ready_dir.clone();
        tokio::spawn(async move {
            let Ok(entries) = fs::read_dir(&ready) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if let Err(e) = up.upload_and_delete(&path).await {
                    error!(file = %path.display(), "falha no upload do WARC: {e:#}");
                }
            }
        });
    }

    fn new_file(&self) -> Result<OpenFile> {
        let now = chrono::Utc::now();
        let name = format!(
            "kobbo-{}-{}.warc.gz",
            now.format("%Y%m%d%H%M%S"),
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        );
        let path = self.open_dir.join(&name);
        let mut f = OpenFile {
            name: name.clone(),
            path: path.clone(),
            out: BufWriter::new(File::create(&path)?),
            offset: 0,
        };

        let info = format!(
            "software: {}\r\nformat: WARC File Format 1.1\r\nconformsTo: https://iipc.github.io/warc-specifications/specifications/warc-format/warc-1.1/\r\n",
            self.software
        );
        let header = record_header(
            "warcinfo",
            None,
            "application/warc-fields",
            info.len(),
            &[("WARC-Filename", &name)],
        );
        write_member(&mut f, &header, info.as_bytes())?;
        Ok(f)
    }

    /// Grava uma resposta. Retorna (nome do arquivo, offset do registro).
    pub fn write_response(&self, r: &WarcResponse) -> Result<(String, u64)> {
        let mut block = Vec::with_capacity(r.body.len() + 1024);
        block.extend_from_slice(format!("HTTP/1.1 {} {}\r\n", r.status, r.reason).as_bytes());
        for (k, v) in r.headers {
            // O corpo já foi descomprimido pelo reqwest; esses cabeçalhos mentiriam.
            let k = k.as_str();
            if k.eq_ignore_ascii_case("content-encoding")
                || k.eq_ignore_ascii_case("content-length")
                || k.eq_ignore_ascii_case("transfer-encoding")
            {
                continue;
            }
            block.extend_from_slice(k.as_bytes());
            block.extend_from_slice(b": ");
            block.extend_from_slice(v.as_bytes());
            block.extend_from_slice(b"\r\n");
        }
        block.extend_from_slice(format!("Content-Length: {}\r\n\r\n", r.body.len()).as_bytes());
        block.extend_from_slice(r.body);

        let ip = r.remote_ip.map(|ip| ip.to_string());
        let mut extra = vec![];
        if let Some(ip) = &ip {
            extra.push(("WARC-IP-Address", ip.as_str()));
        }
        let header = record_header(
            "response",
            Some(r.url),
            "application/http;msgtype=response",
            block.len(),
            &extra,
        );

        let mut guard = self.current.lock().unwrap();
        if guard.is_none() {
            *guard = Some(self.new_file()?);
        }
        let f = guard.as_mut().unwrap();
        let offset = f.offset;
        write_member(f, &header, &block)?;
        let name = f.name.clone();

        if f.offset >= self.rotate_bytes {
            let closed = guard.take().unwrap();
            drop(guard);
            self.close(closed)?;
            self.upload_pending();
        }
        Ok((name, offset))
    }

    fn close(&self, mut f: OpenFile) -> Result<()> {
        f.out.flush()?;
        drop(f.out);
        fs::rename(&f.path, self.ready_dir.join(&f.name))?;
        info!(file = f.name, bytes = f.offset, "WARC fechado");
        Ok(())
    }

    /// Arquivos fechados aguardando upload: (quantidade, bytes).
    pub fn pending(&self) -> (usize, u64) {
        fs::read_dir(&self.ready_dir)
            .map(|d| {
                d.flatten().fold((0, 0), |(n, b), e| {
                    (n + 1, b + e.metadata().map(|m| m.len()).unwrap_or(0))
                })
            })
            .unwrap_or((0, 0))
    }

    pub fn uploads_enabled(&self) -> bool {
        self.uploader.is_some()
    }

    /// Fecha o arquivo atual e envia o que estiver pendente (usado no shutdown).
    pub async fn finish(&self) -> Result<()> {
        let current = self.current.lock().unwrap().take();
        if let Some(f) = current {
            self.close(f)?;
        }
        if let Some(up) = &self.uploader {
            for entry in fs::read_dir(&self.ready_dir)?.flatten() {
                up.upload_and_delete(&entry.path()).await?;
            }
        }
        Ok(())
    }
}

fn record_header(
    kind: &str,
    uri: Option<&str>,
    content_type: &str,
    len: usize,
    extra: &[(&str, &str)],
) -> String {
    let mut h = format!(
        "WARC/1.1\r\nWARC-Type: {kind}\r\nWARC-Record-ID: <urn:uuid:{}>\r\nWARC-Date: {}\r\n",
        uuid::Uuid::new_v4(),
        chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ")
    );
    if let Some(uri) = uri {
        h.push_str(&format!("WARC-Target-URI: {uri}\r\n"));
    }
    for (k, v) in extra {
        h.push_str(&format!("{k}: {v}\r\n"));
    }
    h.push_str(&format!(
        "Content-Type: {content_type}\r\nContent-Length: {len}\r\n\r\n"
    ));
    h
}

fn write_member(f: &mut OpenFile, header: &str, block: &[u8]) -> Result<()> {
    let mut gz = GzEncoder::new(
        Vec::with_capacity(block.len() / 3 + 256),
        Compression::new(6),
    );
    gz.write_all(header.as_bytes())?;
    gz.write_all(block)?;
    gz.write_all(b"\r\n\r\n")?;
    let bytes = gz.finish()?;
    f.out.write_all(&bytes)?;
    f.offset += bytes.len() as u64;
    Ok(())
}

#[derive(Clone)]
struct Uploader {
    store: Arc<dyn ObjectStore>,
}

impl Uploader {
    fn from_config(c: &S3Config) -> Result<Option<Self>> {
        let Some(endpoint) = c.s3_endpoint.as_deref().filter(|e| !e.is_empty()) else {
            return Ok(None);
        };
        let (Some(key), Some(secret)) = (
            c.s3_access_key.clone().filter(|k| !k.is_empty()),
            c.s3_secret_key.clone().filter(|k| !k.is_empty()),
        ) else {
            warn!("S3_ENDPOINT definido mas S3_ACCESS_KEY/S3_SECRET_KEY vazios: upload desativado");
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
        Ok(Some(Self {
            store: Arc::new(s3),
        }))
    }

    async fn upload_and_delete(&self, path: &Path) -> Result<()> {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .context("nome inválido")?;
        // kobbo-YYYYMMDDHHMMSS-xxxx.warc.gz -> warc/YYYY/MM/DD/<nome>
        let ts = name.get(6..14).unwrap_or("00000000");
        let key = ObjPath::from(format!(
            "warc/{}/{}/{}/{name}",
            &ts[..4],
            &ts[4..6],
            &ts[6..8]
        ));

        let upload = self.store.put_multipart(&key).await?;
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
        tokio::fs::remove_file(path).await?;
        info!(%key, "WARC enviado ao S3");
        Ok(())
    }
}
