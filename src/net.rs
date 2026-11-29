use anyhow::{Context, Result, bail};
use bytes::Bytes;
use flate2::read::GzDecoder;
use http::{HeaderMap, HeaderValue, Method, Request, StatusCode, Uri};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::{http1, http2};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::{
    ClientConfig, RootCertStore, client::ClientSessionMemoryCache, pki_types::ServerName,
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::{self, Read},
    net::SocketAddr,
    sync::{Arc, Mutex, OnceLock, mpsc},
    thread,
    time::{Duration, Instant},
};
use tokio::{
    net::{TcpStream, lookup_host},
    runtime::{Builder as RtBuilder, Handle},
    sync::mpsc as async_mpsc,
    time::timeout,
};
use tokio_rustls::TlsConnector;
use url::Url;

const DNS_TTL: Duration = Duration::from_secs(300);
const IDLE_H1_TTL: Duration = Duration::from_secs(75);
const MAX_IDLE_H1_PER_HOST: usize = 4;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const REQ_TIMEOUT: Duration = Duration::from_secs(12);
const STREAM_QUEUE_FRAMES: usize = 8;

#[derive(Clone)]
struct HostKey {
    host: String,
    port: u16,
    tls: bool,
}

impl HostKey {
    fn pool_key(&self) -> String {
        format!("{}:{}:{}", self.tls as u8, self.host, self.port)
    }
}

type ReqBody = Full<Bytes>;

enum Conn {
    H2(http2::SendRequest<ReqBody>),
    H1(http1::SendRequest<ReqBody>),
}

struct NetInner {
    rt: Handle,
    tls: TlsConnector,
    dns: Mutex<HashMap<String, (Instant, Vec<SocketAddr>)>>,
    h2: Mutex<HashMap<String, http2::SendRequest<ReqBody>>>,
    connecting: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    h1: Mutex<HashMap<String, VecDeque<(http1::SendRequest<ReqBody>, Instant)>>>,
    warmed_clusters: Mutex<HashSet<String>>,
    warmed_hosts: Mutex<HashSet<String>>,
}

#[derive(Clone)]
pub struct NetClient {
    inner: Arc<NetInner>,
    user_agent: Arc<str>,
}

static SHARED_NET: OnceLock<NetClient> = OnceLock::new();

pub struct StreamResponse {
    pub status: u16,
    pub content_range: Option<String>,
    pub content_length: Option<u64>,
    pub reader: ChannelReader,
}

pub struct ChannelReader {
    rx: async_mpsc::Receiver<Result<Bytes>>,
    cur: Bytes,
    pos: usize,
    eof: bool,
}

impl ChannelReader {
    fn new(rx: async_mpsc::Receiver<Result<Bytes>>) -> Self {
        Self {
            rx,
            cur: Bytes::new(),
            pos: 0,
            eof: false,
        }
    }

    pub(crate) fn into_async(self) -> (Bytes, usize, async_mpsc::Receiver<Result<Bytes>>) {
        (self.cur, self.pos, self.rx)
    }
}

pub(crate) struct AsyncStream {
    pub status: u16,
    pub content_range: Option<String>,
    pub content_length: Option<u64>,
    body: hyper::body::Incoming,
    inner: Arc<NetInner>,
    key: HostKey,
    h1: Option<http1::SendRequest<ReqBody>>,
    completed: bool,
}

impl AsyncStream {
    pub(crate) async fn next_chunk(&mut self) -> Result<Option<Bytes>> {
        loop {
            match timeout(REQ_TIMEOUT, self.body.frame()).await {
                Ok(Some(Ok(frame))) => {
                    if let Ok(data) = frame.into_data()
                        && !data.is_empty()
                    {
                        return Ok(Some(data));
                    }
                }
                Ok(Some(Err(e))) => return Err(e.into()),
                Ok(None) => {
                    self.completed = true;
                    return Ok(None);
                }
                Err(_) => bail!("Stream read timeout"),
            }
        }
    }
}

impl Drop for AsyncStream {
    fn drop(&mut self) {
        if self.completed
            && let Some(s) = self.h1.take()
        {
            NetClient::return_h1(&self.inner, &self.key, s);
        }
    }
}

impl Read for ChannelReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() || self.eof {
            return Ok(0);
        }
        while self.pos >= self.cur.len() {
            let msg = self.rx.blocking_recv();
            match msg {
                Some(Ok(chunk)) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    self.cur = chunk;
                    self.pos = 0;
                    break;
                }
                Some(Err(e)) => {
                    self.eof = true;
                    return Err(io::Error::new(io::ErrorKind::Other, e.to_string()));
                }
                None => {
                    self.eof = true;
                    return Ok(0);
                }
            }
        }
        let avail = &self.cur[self.pos..];
        let n = avail.len().min(out.len());
        out[..n].copy_from_slice(&avail[..n]);
        self.pos += n;
        Ok(n)
    }
}

impl NetClient {
    pub fn new(user_agent: &str) -> Result<Self> {
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut cfg = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .context("TLS versions")?
            .with_root_certificates(roots)
            .with_no_client_auth();
        cfg.resumption =
            rustls::client::Resumption::store(Arc::new(ClientSessionMemoryCache::new(256)));
        cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];

        let rt = RtBuilder::new_current_thread().enable_all().build()?;
        let handle = rt.handle().clone();
        thread::Builder::new()
            .name("sona-net".into())
            .spawn(move || {
                rt.block_on(std::future::pending::<()>());
            })?;

        Ok(Self {
            inner: Arc::new(NetInner {
                rt: handle,
                tls: TlsConnector::from(Arc::new(cfg)),
                dns: Mutex::new(HashMap::new()),
                h2: Mutex::new(HashMap::new()),
                connecting: Mutex::new(HashMap::new()),
                h1: Mutex::new(HashMap::new()),
                warmed_clusters: Mutex::new(HashSet::new()),
                warmed_hosts: Mutex::new(HashSet::new()),
            }),
            user_agent: user_agent.into(),
        })
    }

    pub fn init_shared(client: &Self) {
        let _ = SHARED_NET.set(client.clone());
    }

    pub fn shared() -> Result<Self> {
        if let Some(client) = SHARED_NET.get() {
            return Ok(client.clone());
        }
        let client = Self::new(crate::stream::USER_AGENT)?;
        Ok(SHARED_NET.get_or_init(|| client).clone())
    }

    fn run_sync<F, T>(&self, fut: F) -> Result<T>
    where
        F: std::future::Future<Output = Result<T>> + Send + 'static,
        T: Send + 'static,
    {
        let (tx, rx) = mpsc::sync_channel(1);
        self.inner.rt.spawn(async move {
            let _ = tx.send(fut.await);
        });
        rx.recv().context("Network runtime stopped")?
    }

    pub fn prewarm_host(&self, host: &str) {
        let inner = Arc::clone(&self.inner);
        let host = host.to_owned();
        if !inner.warmed_hosts.lock().unwrap().insert(host.clone()) {
            return;
        }
        let ua = self.user_agent.clone();
        self.inner.rt.spawn(async move {
            let _ = Self::prewarm_host_async(&inner, &host, &ua).await;
        });
    }

    pub fn prewarm_cdn_cluster(&self, url: &Url) {
        let Some(host) = url.host_str() else { return };
        let Some((_, suffix)) = host.split_once("---sn-") else {
            self.prewarm_host(host);
            return;
        };
        let cluster = format!("sn-{suffix}");
        if !self
            .inner
            .warmed_clusters
            .lock()
            .unwrap()
            .insert(cluster.clone())
        {
            return;
        }
        // Pre-warm sibling edge hosts rr1..rr6 for this user's local CDN cache cluster.
        for i in 1..=6 {
            let sibling = format!("rr{i}---{cluster}");
            self.prewarm_host(&sibling);
        }
    }

    async fn prewarm_host_async(inner: &Arc<NetInner>, host: &str, ua: &str) -> Result<()> {
        let key = HostKey {
            host: host.to_owned(),
            port: 443,
            tls: true,
        };
        if host == "www.youtube.com" || host == "music.youtube.com" {
            let _ = Self::get_or_connect(inner, &key, true).await?;
            return Ok(());
        }
        let url = Url::parse(&format!("https://{host}/generate_204"))?;
        let conn = Self::get_or_connect(inner, &key, true).await?;
        let is_h2 = matches!(conn, Conn::H2(_));
        let req = Self::build_req(Method::GET, &url, &key, is_h2, ua, &HeaderMap::new(), Bytes::new())?;
        match conn {
            Conn::H2(mut s) => {
                s.ready().await?;
                let resp = s.send_request(req).await?;
                let _ = resp.into_body().collect().await;
            }
            Conn::H1(mut s) => {
                s.ready().await?;
                let resp = s.send_request(req).await?;
                let _ = resp.into_body().collect().await;
                Self::return_h1(inner, &key, s);
            }
        }
        Ok(())
    }

    async fn resolve_addrs(
        inner: &NetInner,
        host: &str,
        port: u16,
        bypass_cache: bool,
    ) -> Result<Vec<SocketAddr>> {
        let cache_key = format!("{host}:{port}");
        if !bypass_cache {
            let guard = inner.dns.lock().unwrap();
            if let Some((at, addrs)) = guard.get(&cache_key)
                && at.elapsed() < DNS_TTL
                && !addrs.is_empty()
            {
                return Ok(addrs.clone());
            }
        }
        let addrs: Vec<SocketAddr> = lookup_host((host, port)).await?.collect();
        if addrs.is_empty() {
            bail!("DNS returned no addresses for {host}");
        }
        inner
            .dns
            .lock()
            .unwrap()
            .insert(cache_key, (Instant::now(), addrs.clone()));
        Ok(addrs)
    }

    async fn connect_tcp_happy(inner: &NetInner, host: &str, port: u16) -> Result<TcpStream> {
        let addrs = Self::resolve_addrs(inner, host, port, false).await?;
        match Self::race_addrs(&addrs).await {
            Ok(s) => Ok(s),
            Err(_) => {
                // Retry once with fresh DNS in case cached IP rotated.
                let fresh = Self::resolve_addrs(inner, host, port, true).await?;
                Self::race_addrs(&fresh).await
            }
        }
    }

    async fn race_addrs(addrs: &[SocketAddr]) -> Result<TcpStream> {
        let v6 = addrs.iter().copied().find(SocketAddr::is_ipv6);
        let v4 = addrs.iter().copied().find(SocketAddr::is_ipv4);
        let stream = match (v6, v4) {
            (Some(a6), Some(a4)) => {
                let (tx, mut rx) = tokio::sync::mpsc::channel(2);
                let tx6 = tx.clone();
                let h6 = tokio::spawn(async move {
                    let _ = tx6.send(TcpStream::connect(a6).await).await;
                });
                let h4 = tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(15)).await;
                    let _ = tx.send(TcpStream::connect(a4).await).await;
                });
                let mut res = Err(io::Error::new(io::ErrorKind::TimedOut, "connect failed"));
                while let Some(attempt) = rx.recv().await {
                    if attempt.is_ok() {
                        res = attempt;
                        break;
                    }
                    res = attempt;
                }
                h6.abort();
                h4.abort();
                res?
            }
            (Some(a), None) | (None, Some(a)) => TcpStream::connect(a).await?,
            (None, None) => bail!("No addresses to connect"),
        };
        let _ = stream.set_nodelay(true);
        Ok(stream)
    }

    async fn connect_new(inner: &Arc<NetInner>, key: &HostKey) -> Result<Conn> {
        let tcp = timeout(
            CONNECT_TIMEOUT,
            Self::connect_tcp_happy(inner, &key.host, key.port),
        )
        .await
        .context("TCP connect timeout")??;
        if !key.tls {
            let io = TokioIo::new(tcp);
            let (sender, conn) = http1::Builder::new().handshake(io).await?;
            inner.rt.spawn(async move {
                let _ = conn.await;
            });
            return Ok(Conn::H1(sender));
        }
        let server_name = ServerName::try_from(key.host.clone())
            .map_err(|_| anyhow::anyhow!("Invalid TLS hostname"))?;
        let tls = timeout(CONNECT_TIMEOUT, inner.tls.connect(server_name, tcp))
            .await
            .context("TLS handshake timeout")??;
        let is_h2 = tls.get_ref().1.alpn_protocol().is_some_and(|p| p == b"h2");
        let io = TokioIo::new(tls);
        if is_h2 {
            let (sender, conn) = http2::Builder::new(TokioExecutor::new())
                .adaptive_window(true)
                .max_header_list_size(256 * 1024)
                .handshake(io)
                .await?;
            let pk = key.pool_key();
            let inner_bg = Arc::clone(inner);
            inner.rt.spawn(async move {
                let _ = conn.await;
                let mut pool = inner_bg.h2.lock().unwrap();
                if pool.get(&pk).is_some_and(|sender| sender.is_closed()) {
                    pool.remove(&pk);
                }
            });
            Ok(Conn::H2(sender))
        } else {
            let (sender, conn) = http1::Builder::new().handshake(io).await?;
            inner.rt.spawn(async move {
                let _ = conn.await;
            });
            Ok(Conn::H1(sender))
        }
    }

    async fn get_or_connect(
        inner: &Arc<NetInner>,
        key: &HostKey,
        prefer_h2_lock: bool,
    ) -> Result<Conn> {
        #[cfg(feature = "profiling")]
        if crate::profile::offline() {
            bail!("Network disabled for fixture benchmarks");
        }
        let pk = key.pool_key();
        let h2_cand = { inner.h2.lock().unwrap().get(&pk).cloned() };
        if let Some(mut s) = h2_cand
            && !s.is_closed()
            && s.ready().await.is_ok()
        {
            return Ok(Conn::H2(s));
        }

        loop {
            let popped = {
                let mut h1 = inner.h1.lock().unwrap();
                h1.get_mut(&pk).and_then(|q| {
                    while let Some((s, at)) = q.pop_front() {
                        if at.elapsed() < IDLE_H1_TTL && !s.is_closed() {
                            return Some(s);
                        }
                    }
                    None
                })
            };
            let Some(mut s) = popped else { break };
            if s.ready().await.is_ok() {
                return Ok(Conn::H1(s));
            }
        }

        if prefer_h2_lock {
            let lock = {
                let mut map = inner.connecting.lock().unwrap();
                Arc::clone(
                    map.entry(pk.clone())
                        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
                )
            };
            let _g = lock.lock().await;
            let h2_cand = { inner.h2.lock().unwrap().get(&pk).cloned() };
            if let Some(mut s) = h2_cand
                && !s.is_closed()
                && s.ready().await.is_ok()
            {
                return Ok(Conn::H2(s));
            }
            let conn = Self::connect_new(inner, key).await?;
            if let Conn::H2(ref s) = conn {
                inner.h2.lock().unwrap().insert(pk, s.clone());
            }
            return Ok(conn);
        }

        let conn = Self::connect_new(inner, key).await?;
        if let Conn::H2(ref s) = conn {
            inner.h2.lock().unwrap().insert(pk, s.clone());
        }
        Ok(conn)
    }

    fn return_h1(inner: &NetInner, key: &HostKey, sender: http1::SendRequest<ReqBody>) {
        if sender.is_closed() {
            return;
        }
        let pk = key.pool_key();
        let mut h1 = inner.h1.lock().unwrap();
        let q = h1.entry(pk).or_default();
        while q.len() >= MAX_IDLE_H1_PER_HOST {
            q.pop_front();
        }
        q.push_back((sender, Instant::now()));
    }

    fn host_key(url: &Url) -> Result<HostKey> {
        let host = url.host_str().context("URL missing host")?.to_owned();
        let tls = url.scheme() == "https";
        let port = url
            .port_or_known_default()
            .unwrap_or(if tls { 443 } else { 80 });
        Ok(HostKey { host, port, tls })
    }

    fn build_headers(headers: &[(&str, &str)]) -> Result<HeaderMap> {
        let mut map = HeaderMap::with_capacity(headers.len());
        for (k, v) in headers {
            let name = http::header::HeaderName::from_bytes(k.as_bytes())?;
            let val = HeaderValue::from_str(v)?;
            map.insert(name, val);
        }
        Ok(map)
    }

    fn build_req(
        method: Method,
        url: &Url,
        key: &HostKey,
        is_h2: bool,
        ua: &str,
        extra_headers: &HeaderMap,
        body: Bytes,
    ) -> Result<Request<ReqBody>> {
        let uri: Uri = if is_h2 {
            url.as_str().parse()?
        } else {
            let path_q = match url.query() {
                Some(q) => format!("{}?{q}", url.path()),
                None => url.path().to_owned(),
            };
            if path_q.is_empty() {
                "/".parse()?
            } else {
                path_q.parse()?
            }
        };
        let mut b = Request::builder().method(method).uri(uri);
        if !is_h2 {
            b = b.header("host", key.host.as_str());
        }
        if !extra_headers.contains_key(http::header::USER_AGENT) {
            b = b.header(http::header::USER_AGENT, ua);
        }
        for (k, v) in extra_headers {
            b = b.header(k, v);
        }
        Ok(b.body(Full::new(body))?)
    }

    fn request_buffered(
        &self,
        method: Method,
        url_str: &str,
        headers: HeaderMap,
        body: Bytes,
        max_bytes: usize,
        timeout_dur: Duration,
    ) -> Result<(HeaderMap<HeaderValue>, Bytes)> {
        profile_scope!("request_buffered");
        self.run_sync(self.buffered_request(
            method,
            Url::parse(url_str)?,
            headers,
            body,
            max_bytes,
            timeout_dur,
        ))
    }

    fn buffered_request(
        &self,
        method: Method,
        mut current_url: Url,
        headers: HeaderMap,
        body: Bytes,
        max_bytes: usize,
        timeout_dur: Duration,
    ) -> impl Future<Output = Result<(HeaderMap<HeaderValue>, Bytes)>> + Send + 'static {
        let ua = self.user_agent.clone();
        let inner = Arc::clone(&self.inner);

        async move {
            let (status, resp_headers, raw) = timeout(timeout_dur, async {
                for _hop in 0..=5 {
                    let key = Self::host_key(&current_url)?;
                    let prefer_h2 = key.tls;
                    let mut out = None;
                    for attempt in 0..2 {
                        let conn = Self::get_or_connect(&inner, &key, prefer_h2).await?;
                        let is_h2 = matches!(conn, Conn::H2(_));
                        let req = Self::build_req(
                            method.clone(),
                            &current_url,
                            &key,
                            is_h2,
                            &ua,
                            &headers,
                            body.clone(),
                        )?;
                        let res = match conn {
                            Conn::H2(mut s) => {
                                if s.ready().await.is_err() && attempt == 0 {
                                    continue;
                                }
                                match s.send_request(req).await {
                                    Ok(r) => (r, None),
                                    Err(_) if attempt == 0 => continue,
                                    Err(e) => return Err(e.into()),
                                }
                            }
                            Conn::H1(mut s) => {
                                if s.ready().await.is_err() && attempt == 0 {
                                    continue;
                                }
                                match s.send_request(req).await {
                                    Ok(r) => (r, Some(s)),
                                    Err(_) if attempt == 0 => continue,
                                    Err(e) => return Err(e.into()),
                                }
                            }
                        };
                        let (resp, h1_opt) = res;
                        let (parts, mut resp_body) = resp.into_parts();
                        let bytes = if max_bytes == usize::MAX {
                            resp_body.collect().await?.to_bytes()
                        } else {
                            let mut buf = Vec::new();
                            while let Some(frame) = resp_body.frame().await {
                                let frame = frame?;
                                if let Ok(data) = frame.into_data() {
                                    let take = data.len().min(max_bytes.saturating_sub(buf.len()));
                                    buf.extend_from_slice(&data[..take]);
                                    if buf.len() >= max_bytes {
                                        break;
                                    }
                                }
                            }
                            Bytes::from(buf)
                        };
                        if let Some(s) = h1_opt {
                            Self::return_h1(&inner, &key, s);
                        }
                        out = Some((parts.status, parts.headers, bytes));
                        break;
                    }
                    let (status, resp_hdrs, bytes) = out.context("Request retries exhausted")?;
                    if status.is_redirection()
                        && method == Method::GET
                        && let Some(loc) = resp_hdrs.get("location").and_then(|v| v.to_str().ok())
                        && let Ok(next_url) = current_url.join(loc)
                    {
                        current_url = next_url;
                        continue;
                    }
                    return Ok::<_, anyhow::Error>((status, resp_hdrs, bytes));
                }
                bail!("Too many redirects")
            })
            .await
            .context("HTTP request timeout")??;

            if !status.is_success() {
                bail!("HTTP status {status}");
            }
            Ok((resp_headers, raw))
        }
    }

    pub fn post_json(
        &self,
        url_str: &str,
        headers: &[(&str, &str)],
        body: Vec<u8>,
    ) -> Result<Bytes> {
        let mut hdrs = Self::build_headers(headers)?;
        hdrs.insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        hdrs.insert(
            http::header::ACCEPT_ENCODING,
            HeaderValue::from_static("gzip"),
        );
        let (resp_headers, raw) = self.request_buffered(
            Method::POST,
            url_str,
            hdrs,
            body.into(),
            usize::MAX,
            REQ_TIMEOUT,
        )?;
        decode_content(&resp_headers, raw)
    }

    pub fn get_text(&self, url_str: &str) -> Result<String> {
        let mut hdrs = HeaderMap::with_capacity(1);
        hdrs.insert(
            http::header::ACCEPT_ENCODING,
            HeaderValue::from_static("gzip"),
        );
        let (resp_headers, raw) = self.request_buffered(
            Method::GET,
            url_str,
            hdrs,
            Bytes::new(),
            usize::MAX,
            REQ_TIMEOUT,
        )?;
        let decoded = decode_content_vec(&resp_headers, raw)?;
        Ok(String::from_utf8(decoded)?)
    }

    pub fn get_bytes(
        &self,
        url_str: &str,
        headers: &[(&str, &str)],
        max_bytes: usize,
        timeout_dur: Duration,
    ) -> Result<Vec<u8>> {
        let mut hdrs = Self::build_headers(headers)?;
        hdrs.entry(http::header::ACCEPT_ENCODING)
            .or_insert_with(|| HeaderValue::from_static("gzip"));
        let (resp_headers, raw) =
            self.request_buffered(Method::GET, url_str, hdrs, Bytes::new(), max_bytes, timeout_dur)?;
        decode_content_vec(&resp_headers, raw)
    }

    pub async fn get_cover(&self, url: &str) -> Result<Vec<u8>> {
        let mut headers = HeaderMap::with_capacity(1);
        headers.insert(
            http::header::ACCEPT_ENCODING,
            HeaderValue::from_static("gzip"),
        );
        let request = self.buffered_request(
            Method::GET,
            Url::parse(url)?,
            headers,
            Bytes::new(),
            2 * 1024 * 1024,
            Duration::from_secs(6),
        );
        let (headers, raw) = self
            .inner
            .rt
            .spawn(request)
            .await
            .context("Network runtime stopped")??;
        decode_content_vec(&headers, raw)
    }

    pub fn spawn<F>(&self, fut: F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        self.inner.rt.spawn(fut);
    }

    pub fn spawn_blocking<F>(&self, f: F)
    where
        F: FnOnce() + Send + 'static,
    {
        self.inner.rt.spawn_blocking(f);
    }

    pub(crate) async fn open_async_stream(
        &self,
        url_str: &str,
        range: Option<(u64, u64)>,
    ) -> Result<AsyncStream> {
        let mut current_url = Url::parse(url_str)?;
        let ua = self.user_agent.clone();
        let inner = Arc::clone(&self.inner);
        let mut range_hdr = HeaderMap::new();
        if let Some((s, e)) = range {
            range_hdr.insert(
                http::header::RANGE,
                HeaderValue::from_str(&format!("bytes={s}-{e}"))?,
            );
        }

        let (status, hdrs, body, key, h1_opt) = timeout(REQ_TIMEOUT, async {
            for _hop in 0..=4 {
                let key = Self::host_key(&current_url)?;
                let mut opened = None;
                for attempt in 0..2 {
                    let conn = Self::get_or_connect(&inner, &key, key.tls).await?;
                    let is_h2 = matches!(conn, Conn::H2(_));
                    let req = Self::build_req(
                        Method::GET,
                        &current_url,
                        &key,
                        is_h2,
                        &ua,
                        &range_hdr,
                        Bytes::new(),
                    )?;
                    let (resp, h1_opt) = match conn {
                        Conn::H2(mut s) => {
                            if s.ready().await.is_err() && attempt == 0 {
                                continue;
                            }
                            match s.send_request(req).await {
                                Ok(r) => (r, None),
                                Err(_) if attempt == 0 => continue,
                                Err(e) => return Err(e.into()),
                            }
                        }
                        Conn::H1(mut s) => {
                            if s.ready().await.is_err() && attempt == 0 {
                                continue;
                            }
                            match s.send_request(req).await {
                                Ok(r) => (r, Some(s)),
                                Err(_) if attempt == 0 => continue,
                                Err(e) => return Err(e.into()),
                            }
                        }
                    };
                    opened = Some((resp, h1_opt));
                    break;
                }
                let (resp, h1_opt) = opened.context("Stream retries exhausted")?;
                let (parts, body) = resp.into_parts();
                let status = parts.status;
                let hdrs = parts.headers;
                if status.is_redirection()
                    && let Some(loc) = hdrs.get("location").and_then(|v| v.to_str().ok())
                    && let Ok(next_url) = current_url.join(loc)
                {
                    let _ = body.collect().await;
                    if let Some(s) = h1_opt {
                        Self::return_h1(&inner, &key, s);
                    }
                    current_url = next_url;
                    continue;
                }
                return Ok::<_, anyhow::Error>((status, hdrs, body, key, h1_opt));
            }
            bail!("Too many stream redirects")
        })
        .await
        .context("HTTP stream open timeout")??;

        if status != StatusCode::OK && status != StatusCode::PARTIAL_CONTENT {
            bail!("HTTP status {}", status.as_u16());
        }
        let content_range = hdrs
            .get("content-range")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let content_length = hdrs
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok());

        Ok(AsyncStream {
            status: status.as_u16(),
            content_range,
            content_length,
            body,
            inner: Arc::clone(&self.inner),
            key,
            h1: h1_opt,
            completed: false,
        })
    }

    pub fn get_stream(&self, url_str: &str, range: Option<(u64, u64)>) -> Result<StreamResponse> {
        profile_scope!("get_stream");
        let client = self.clone();
        let url = url_str.to_owned();
        let (status, content_range, content_length, rx) = self.run_sync(async move {
            let mut stream = client.open_async_stream(&url, range).await?;
            let status = stream.status;
            let content_range = stream.content_range.clone();
            let content_length = stream.content_length;
            let (tx, rx) = async_mpsc::channel(STREAM_QUEUE_FRAMES);
            client.inner.rt.spawn(async move {
                loop {
                    let chunk = tokio::select! {
                        _ = tx.closed() => break,
                        res = stream.next_chunk() => res,
                    };
                    match chunk {
                        Ok(Some(data)) => {
                            if tx.send(Ok(data)).await.is_err() {
                                break;
                            }
                        }
                        Ok(None) => break,
                        Err(e) => {
                            let _ = tx.send(Err(e)).await;
                            break;
                        }
                    }
                }
            });
            Ok::<_, anyhow::Error>((status, content_range, content_length, rx))
        })?;

        Ok(StreamResponse {
            status,
            content_range,
            content_length,
            reader: ChannelReader::new(rx),
        })
    }
}

fn decode_content_vec(headers: &HeaderMap<HeaderValue>, raw: Bytes) -> Result<Vec<u8>> {
    let is_gzip = headers
        .get("content-encoding")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("gzip"));
    if is_gzip {
        let mut dec = GzDecoder::new(raw.as_ref());
        let mut out = Vec::with_capacity(raw.len() * 3);
        dec.read_to_end(&mut out)?;
        Ok(out)
    } else {
        Ok(raw.into())
    }
}

fn decode_content(headers: &HeaderMap<HeaderValue>, raw: Bytes) -> Result<Bytes> {
    let is_gzip = headers
        .get("content-encoding")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("gzip"));
    if is_gzip {
        Ok(decode_content_vec(headers, raw)?.into())
    } else {
        Ok(raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn net_h2_smoke_test() {
        let client = NetClient::new("Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15").unwrap();
        let body =
            br#"{"context":{"client":{"clientName":"VISIONOS","clientVersion":"1.02","hl":"en"}}}"#;
        let res = client.post_json(
            "https://www.youtube.com/youtubei/v1/visitor_id?prettyPrint=false&fields=responseContext(visitorData)",
            &[("X-YouTube-Client-Name", "101"), ("X-YouTube-Client-Version", "1.02")],
            body.to_vec(),
        );
        assert!(res.is_ok(), "post_json failed: {:?}", res.err());
        let page = client.get_text("https://music.youtube.com/?hl=en");
        assert!(page.is_ok(), "get_text failed: {:?}", page.err());
    }
}
