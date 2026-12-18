//! Everything that talks to the server.
//!
//! The UI runs on GPUI's executor; the MongoDB driver needs Tokio. All server
//! work is therefore spawned on one shared Tokio runtime and the UI awaits the
//! returned handle, which works from any executor.
//!
//! The driver is a patched 3.11.0 (`vendor/mongodb`) that accepts servers
//! reporting wire version 8 (MongoDB 4.2), which includes Open Telekom Cloud
//! DDS and other 4.2-compatible forks. Upstream 3.9+, like the Node driver in
//! MongoDB Compass, refuses to connect to those.

use anyhow::{Context as _, Result, anyhow};
use bson::{Bson, Document, doc};
use futures::TryStreamExt as _;
use mongodb::{
    Client, IndexModel,
    options::{ClientOptions, FindOptions, IndexOptions},
};
use std::future::Future;
use std::sync::OnceLock;
use std::time::Duration;

/// Documents a stage preview or schema sample shows at most.
pub const PREVIEW_LIMIT: i64 = 20;

fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("rongo-io")
            .enable_all()
            .build()
            .expect("failed to start the Tokio runtime")
    })
}

/// Run `fut` on the Tokio runtime and get a future that resolves on any executor.
pub fn spawn<T: Send + 'static>(
    fut: impl Future<Output = Result<T>> + Send + 'static,
) -> impl Future<Output = Result<T>> + Send + 'static {
    let handle = runtime().spawn(fut);
    async move { handle.await.map_err(|e| anyhow!("background task failed: {e}"))? }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Namespace {
    pub db: String,
    pub coll: String,
}

impl Namespace {
    pub fn new(db: impl Into<String>, coll: impl Into<String>) -> Self {
        Self { db: db.into(), coll: coll.into() }
    }
}

impl std::fmt::Display for Namespace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.db, self.coll)
    }
}

#[derive(Debug, Clone)]
pub struct ServerInfo {
    pub version: String,
    pub max_wire_version: i32,
    pub topology: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DatabaseInfo {
    pub name: String,
    pub size_on_disk: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CollectionKind {
    Collection,
    View,
    TimeSeries,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectionInfo {
    pub name: String,
    pub kind: CollectionKind,
}

#[derive(Debug, Clone, Default)]
pub struct FindQuery {
    pub filter: Document,
    pub projection: Option<Document>,
    pub sort: Option<Document>,
    pub skip: u64,
    pub limit: i64,
}

#[derive(Debug, Clone)]
pub struct FindResult {
    pub docs: Vec<Document>,
    /// Matching documents, `None` when counting failed or timed out.
    pub total: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IndexInfo {
    pub name: String,
    pub keys: Document,
    pub unique: bool,
    pub sparse: bool,
    pub hidden: bool,
    pub ttl_seconds: Option<i64>,
    pub partial_filter: Option<Document>,
    /// `$indexStats` accesses since the server started, when available.
    pub ops: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct NewIndex {
    pub keys: Document,
    pub name: Option<String>,
    pub unique: bool,
    pub sparse: bool,
    pub ttl_seconds: Option<u64>,
    pub partial_filter: Option<Document>,
}

#[derive(Clone)]
pub struct Mongo {
    client: Client,
    /// Database named in the connection string, if any. Users with access to a
    /// single database often cannot run `listDatabases` without filters.
    default_db: Option<String>,
}

impl Mongo {
    pub async fn connect(uri: &str) -> Result<(Self, ServerInfo)> {
        let mut options = ClientOptions::parse(uri).await.context("invalid connection string")?;
        options.app_name.get_or_insert_with(|| "rongo".to_string());
        options.server_selection_timeout.get_or_insert(Duration::from_secs(10));
        options.connect_timeout.get_or_insert(Duration::from_secs(10));
        let default_db = options.default_database.clone();
        let client = Client::with_options(options)?;

        let admin = client.database("admin");
        // `hello` arrived in 4.4.2 (and 4.2.10); older servers only know isMaster.
        // Only fall back when the server answered and rejected the command; an
        // unreachable server must fail once, not wait out a second timeout.
        let hello = match admin.run_command(doc! { "hello": 1 }).await {
            Ok(reply) => reply,
            Err(e) if matches!(*e.kind, mongodb::error::ErrorKind::Command(_)) => admin
                .run_command(doc! { "isMaster": 1 })
                .await
                .context("could not reach the server")?,
            Err(e) if matches!(*e.kind, mongodb::error::ErrorKind::ServerSelection { .. }) => {
                return Err(anyhow!("{}\n\nDetails: {e}", explain_selection_error(&e.to_string())));
            }
            Err(e) => return Err(anyhow::Error::new(e).context("could not reach the server")),
        };
        let max_wire_version = hello.get_i32("maxWireVersion").unwrap_or_default();
        let topology = if hello.get_str("setName").is_ok() {
            "Replica set"
        } else if hello.get_str("msg").is_ok_and(|m| m == "isdbgrid") {
            "Sharded cluster"
        } else {
            "Standalone"
        }
        .to_string();
        // buildInfo needs no privileges on most deployments but is disabled on
        // some managed services; the version is cosmetic, so tolerate that.
        let version = admin
            .run_command(doc! { "buildInfo": 1 })
            .await
            .ok()
            .and_then(|b| b.get_str("version").ok().map(str::to_string))
            .unwrap_or_else(|| "unknown".into());

        Ok((Self { client, default_db }, ServerInfo { version, max_wire_version, topology }))
    }

    fn coll(&self, ns: &Namespace) -> mongodb::Collection<Document> {
        self.client.database(&ns.db).collection(&ns.coll)
    }

    pub async fn list_databases(&self) -> Result<Vec<DatabaseInfo>> {
        let reply = self
            .client
            .database("admin")
            .run_command(doc! { "listDatabases": 1, "authorizedDatabases": true })
            .await;
        let mut dbs: Vec<DatabaseInfo> = match reply {
            Ok(reply) => reply
                .get_array("databases")
                .map(|a| a.as_slice())
                .unwrap_or_default()
                .iter()
                .filter_map(Bson::as_document)
                .filter_map(|d| {
                    Some(DatabaseInfo {
                        name: d.get_str("name").ok()?.to_string(),
                        size_on_disk: d
                            .get("sizeOnDisk")
                            .and_then(|v| v.as_i64().or(v.as_f64().map(|f| f as i64)).or(v.as_i32().map(i64::from)))
                            .map(|v| v as u64),
                    })
                })
                .collect(),
            Err(e) if self.default_db.is_some() => {
                tracing_note(&format!("listDatabases failed, showing the default database only: {e}"));
                Vec::new()
            }
            Err(e) => return Err(e).context("listing databases"),
        };
        if let Some(name) = &self.default_db
            && !dbs.iter().any(|d| &d.name == name)
        {
            dbs.push(DatabaseInfo { name: name.clone(), size_on_disk: None });
        }
        dbs.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(dbs)
    }

    pub async fn list_collections(&self, db: &str) -> Result<Vec<CollectionInfo>> {
        let reply = self
            .client
            .database(db)
            .run_command(doc! { "listCollections": 1, "nameOnly": false, "authorizedCollections": true })
            .await
            .with_context(|| format!("listing collections of {db}"))?;
        let batch = reply
            .get_document("cursor")
            .and_then(|c| c.get_array("firstBatch"))
            .map(|a| a.to_vec())
            .unwrap_or_default();
        let mut out: Vec<CollectionInfo> = batch
            .iter()
            .filter_map(Bson::as_document)
            .filter_map(|d| {
                let name = d.get_str("name").ok()?.to_string();
                if name.starts_with("system.") {
                    return None;
                }
                let kind = match d.get_str("type").unwrap_or("collection") {
                    "view" => CollectionKind::View,
                    "timeseries" => CollectionKind::TimeSeries,
                    _ => CollectionKind::Collection,
                };
                Some(CollectionInfo { name, kind })
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    pub async fn find(&self, ns: &Namespace, q: FindQuery) -> Result<FindResult> {
        let coll = self.coll(ns);
        let options = FindOptions::builder()
            .projection(q.projection.clone().filter(|p| !p.is_empty()))
            .sort(q.sort.clone().filter(|s| !s.is_empty()))
            .skip(q.skip)
            .limit(q.limit)
            .max_time(Duration::from_secs(60))
            .build();
        let docs: Vec<Document> = coll
            .find(q.filter.clone())
            .with_options(options)
            .await?
            .try_collect()
            .await?;
        let total = if q.filter.is_empty() {
            coll.estimated_document_count().await.ok()
        } else {
            coll.count_documents(q.filter).max_time(Duration::from_secs(5)).await.ok()
        };
        Ok(FindResult { docs, total })
    }

    pub async fn insert_many(&self, ns: &Namespace, docs: Vec<Document>) -> Result<usize> {
        if docs.is_empty() {
            return Ok(0);
        }
        let n = docs.len();
        self.coll(ns).insert_many(docs).await?;
        Ok(n)
    }

    /// Replace the document whose `_id` is `id`. Fails if it no longer exists,
    /// so an edit never silently turns into a no-op.
    pub async fn replace_one(&self, ns: &Namespace, id: Bson, mut replacement: Document) -> Result<()> {
        match replacement.get("_id") {
            Some(new_id) if *new_id != id => {
                return Err(anyhow!("_id cannot be changed; clone the document to give it a new _id"));
            }
            Some(_) => {}
            None => {
                // Keep _id first, as the server would.
                let mut with_id = doc! { "_id": id.clone() };
                with_id.extend(replacement);
                replacement = with_id;
            }
        }
        let result = self.coll(ns).replace_one(doc! { "_id": id }, replacement).await?;
        if result.matched_count == 0 {
            return Err(anyhow!("the document was not found; it may have been deleted"));
        }
        Ok(())
    }

    /// Number of documents matching `filter`.
    pub async fn count(&self, ns: &Namespace, filter: Document) -> Result<u64> {
        let coll = self.coll(ns);
        Ok(if filter.is_empty() {
            coll.count_documents(doc! {}).await?
        } else {
            coll.count_documents(filter).max_time(Duration::from_secs(60)).await?
        })
    }

    /// Delete every document matching `filter`; returns how many were deleted.
    pub async fn delete_many(&self, ns: &Namespace, filter: Document) -> Result<u64> {
        Ok(self.coll(ns).delete_many(filter).await?.deleted_count)
    }

    /// Write every document matching the query (filter, projection and sort;
    /// skip and limit are ignored) to `path`. `progress` counts written
    /// documents as they go. Returns the number written.
    pub async fn export(
        &self,
        ns: &Namespace,
        query: FindQuery,
        format: crate::export::Format,
        path: std::path::PathBuf,
        progress: std::sync::Arc<std::sync::atomic::AtomicU64>,
    ) -> Result<u64> {
        use crate::export::{CsvColumns, CsvWriter, Format, JsonWriter};
        use futures::StreamExt as _;
        use std::sync::atomic::Ordering;

        let open_cursor = || async {
            let options = FindOptions::builder()
                .projection(query.projection.clone().filter(|p| !p.is_empty()))
                .sort(query.sort.clone().filter(|s| !s.is_empty()))
                .batch_size(1000)
                .build();
            self.coll(ns).find(query.filter.clone()).with_options(options).await
        };
        // Write next to the target and rename at the end, so a failed export
        // never leaves a truncated file under the chosen name.
        let tmp = path.with_extension(format!("{}.part", format.extension()));
        let file = std::io::BufWriter::new(std::fs::File::create(&tmp).with_context(|| format!("cannot write {}", tmp.display()))?);
        let result: Result<u64> = async {
            match format {
                Format::Json | Format::JsonCanonical => {
                    let mut w = JsonWriter::new(file, format == Format::JsonCanonical)?;
                    let mut cursor = open_cursor().await?;
                    while let Some(doc) = cursor.next().await {
                        w.write(doc?)?;
                        progress.fetch_add(1, Ordering::Relaxed);
                    }
                    Ok(w.finish()?)
                }
                Format::Csv => {
                    // CSV needs all columns up front: one pass for the header,
                    // one for the rows, so memory stays flat for big exports.
                    let mut columns = CsvColumns::default();
                    let mut cursor = open_cursor().await?;
                    while let Some(doc) = cursor.next().await {
                        columns.add(&doc?);
                    }
                    let mut w = CsvWriter::new(file, columns.into_vec())?;
                    let mut cursor = open_cursor().await?;
                    while let Some(doc) = cursor.next().await {
                        w.write(&doc?)?;
                        progress.fetch_add(1, Ordering::Relaxed);
                    }
                    Ok(w.finish()?)
                }
            }
        }
        .await;
        match result {
            Ok(n) => {
                std::fs::rename(&tmp, &path).with_context(|| format!("cannot write {}", path.display()))?;
                Ok(n)
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                Err(e)
            }
        }
    }

    pub async fn delete_one(&self, ns: &Namespace, id: Bson) -> Result<()> {
        let result = self.coll(ns).delete_one(doc! { "_id": id }).await?;
        if result.deleted_count == 0 {
            return Err(anyhow!("the document was not found; it may already be deleted"));
        }
        Ok(())
    }

    pub async fn aggregate(&self, ns: &Namespace, pipeline: Vec<Document>, limit: Option<i64>) -> Result<Vec<Document>> {
        let mut pipeline = pipeline;
        let writes = pipeline.last().is_some_and(|s| s.contains_key("$out") || s.contains_key("$merge"));
        if let (Some(limit), false) = (limit, writes) {
            pipeline.push(doc! { "$limit": limit });
        }
        let docs = self
            .coll(ns)
            .aggregate(pipeline)
            .allow_disk_use(true)
            .max_time(Duration::from_secs(60))
            .await?
            .try_collect()
            .await?;
        Ok(docs)
    }

    /// A random sample, or the first `size` documents where the server does
    /// not implement `$sample` (some MongoDB-compatible services).
    pub async fn sample(&self, ns: &Namespace, size: i64) -> Result<Vec<Document>> {
        let random = self
            .coll(ns)
            .aggregate(vec![doc! { "$sample": { "size": size } }])
            .allow_disk_use(true)
            .await;
        match random {
            Ok(cursor) => Ok(cursor.try_collect().await?),
            Err(e) if matches!(*e.kind, mongodb::error::ErrorKind::Command(_)) => {
                Ok(self.coll(ns).find(doc! {}).limit(size).await?.try_collect().await?)
            }
            Err(e) => Err(e.into()),
        }
    }

    pub async fn indexes(&self, ns: &Namespace) -> Result<Vec<IndexInfo>> {
        let coll = self.coll(ns);
        let models: Vec<IndexModel> = coll.list_indexes().await?.try_collect().await?;
        // Usage counters need the `indexStats` privilege; carry on without them.
        let stats: Vec<Document> = match coll.aggregate(vec![doc! { "$indexStats": {} }]).await {
            Ok(cursor) => cursor.try_collect().await.unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        let ops_for = |name: &str| {
            stats.iter().find(|s| s.get_str("name") == Ok(name)).and_then(|s| {
                let ops = s.get_document("accesses").ok()?.get("ops")?;
                ops.as_i64().or(ops.as_i32().map(i64::from))
            })
        };
        Ok(models
            .into_iter()
            .map(|m| {
                let o = m.options.unwrap_or_default();
                let name = o.name.clone().unwrap_or_default();
                IndexInfo {
                    ops: ops_for(&name),
                    name,
                    keys: m.keys,
                    unique: o.unique.unwrap_or(false),
                    sparse: o.sparse.unwrap_or(false),
                    hidden: o.hidden.unwrap_or(false),
                    ttl_seconds: o.expire_after.map(|d| d.as_secs() as i64),
                    partial_filter: o.partial_filter_expression,
                }
            })
            .collect())
    }

    pub async fn create_index(&self, ns: &Namespace, index: NewIndex) -> Result<String> {
        if index.keys.is_empty() {
            return Err(anyhow!("an index needs at least one key"));
        }
        let options = IndexOptions::builder()
            .name(index.name.filter(|n| !n.trim().is_empty()))
            .unique(index.unique.then_some(true))
            .sparse(index.sparse.then_some(true))
            .expire_after(index.ttl_seconds.map(Duration::from_secs))
            .partial_filter_expression(index.partial_filter.filter(|f| !f.is_empty()))
            .build();
        let model = IndexModel::builder().keys(index.keys).options(options).build();
        Ok(self.coll(ns).create_index(model).await?.index_name)
    }

    pub async fn drop_index(&self, ns: &Namespace, name: &str) -> Result<()> {
        if name == "_id_" {
            return Err(anyhow!("the _id index cannot be dropped"));
        }
        self.coll(ns).drop_index(name).await?;
        Ok(())
    }

    pub async fn create_collection(&self, ns: &Namespace) -> Result<()> {
        self.client.database(&ns.db).create_collection(&ns.coll).await?;
        Ok(())
    }

    pub async fn drop_collection(&self, ns: &Namespace) -> Result<()> {
        self.coll(ns).drop().await?;
        Ok(())
    }

    pub async fn drop_database(&self, db: &str) -> Result<()> {
        self.client.database(db).drop().await?;
        Ok(())
    }
}

/// A readable first line for a failed connection, from the driver's message.
fn explain_selection_error(details: &str) -> &'static str {
    if details.contains("not valid for name") {
        "The server's TLS certificate does not name this host. If you connect by IP address or \
         through another hostname, add tlsAllowInvalidHostnames=true to the connection string \
         (the certificate itself is still checked)."
    } else if details.contains("UnknownIssuer") || details.contains("unable to get local issuer") {
        "The server's TLS certificate is not signed by a trusted CA. Add tlsCAFile=<path to the \
         CA certificate> to the connection string, e.g. the ca.crt your provider offers for download."
    } else if details.contains("invalid peer certificate") || details.contains("certificate") {
        "The server's TLS certificate was rejected. Check tlsCAFile, or the certificate's validity dates."
    } else if details.contains("Connection refused") {
        "Connection refused: nothing is listening on that host and port."
    } else {
        "Could not reach the server. Check host, port, TLS settings and that your IP is allowed."
    }
}

fn tracing_note(message: &str) {
    eprintln!("rongo: {message}");
}

/// Render a byte count the way Compass does.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 { format!("{bytes} B") } else { format!("{value:.1} {}", UNITS[unit]) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(human_size(12), "12 B");
        assert_eq!(human_size(2048), "2.0 KB");
        assert_eq!(human_size(5 * 1024 * 1024 + 1), "5.0 MB");
    }

    #[test]
    fn connection_errors_are_explained() {
        assert!(explain_selection_error("invalid peer certificate: certificate not valid for name \"10.0.0.1\"").contains("tlsAllowInvalidHostnames"));
        assert!(explain_selection_error("invalid peer certificate: UnknownIssuer").contains("tlsCAFile"));
        assert!(explain_selection_error("Connection refused (os error 111)").starts_with("Connection refused"));
    }

    #[test]
    fn tls_allow_invalid_hostnames_parses() {
        let parse = |uri: &str| runtime().block_on(async { ClientOptions::parse(uri).await });
        let opts = parse("mongodb://10.0.0.1:8635/?tls=true&tlsAllowInvalidHostnames=true&tlsCAFile=ca.crt").unwrap();
        let Some(mongodb::options::Tls::Enabled(tls)) = opts.tls else { panic!("TLS should be on") };
        assert_eq!(tls.allow_invalid_hostnames, Some(true));
        assert_eq!(tls.allow_invalid_certificates, None, "must not switch off chain verification");
        // Combining it with tlsInsecure is ambiguous, as for tlsAllowInvalidCertificates.
        assert!(parse("mongodb://h/?tlsInsecure=true&tlsAllowInvalidHostnames=true").is_err());
        assert!(parse("mongodb://h/?tls=false&tlsAllowInvalidHostnames=true").is_err());
    }

    /// TLS against a live server whose certificate names another host. Set
    /// `RONGO_TLS_TEST_URI` (e.g. `mongodb://127.0.0.1:27019/?tls=true`),
    /// `RONGO_TLS_CA` (the CA that issued the server certificate) and
    /// `RONGO_TLS_OTHER_CA` (an unrelated CA), then run with `--ignored`.
    #[test]
    #[ignore]
    fn live_tls_hostname_mismatch() {
        // Skipped unless configured: `--ignored` runs it alongside the plain live
        // test, and most environments (CI included) have no such TLS server.
        let var = |name: &str| std::env::var(name).ok();
        let (Some(base), Some(ca), Some(other)) =
            (var("RONGO_TLS_TEST_URI"), var("RONGO_TLS_CA"), var("RONGO_TLS_OTHER_CA"))
        else {
            eprintln!("skipped: set RONGO_TLS_TEST_URI, RONGO_TLS_CA and RONGO_TLS_OTHER_CA to run");
            return;
        };
        let try_connect = |extra: String| {
            let uri = format!("{base}&serverSelectionTimeoutMS=3000{extra}");
            runtime().block_on(Mongo::connect(&uri)).map(|_| ()).map_err(|e| format!("{e:#}"))
        };
        let strict = try_connect(format!("&tlsCAFile={ca}"));
        assert!(strict.is_err(), "a name mismatch must fail by default");
        try_connect(format!("&tlsCAFile={ca}&tlsAllowInvalidHostnames=true")).expect("name mismatch allowed");
        let untrusted = try_connect(format!("&tlsCAFile={other}&tlsAllowInvalidHostnames=true"));
        assert!(untrusted.is_err(), "the chain must still be verified");
        try_connect(format!("&tlsCAFile={other}&tlsAllowInvalidCertificates=true")).expect("insecure mode");
        eprintln!("strict: {}\nuntrusted CA: {}", strict.unwrap_err(), untrusted.unwrap_err());
    }

    /// Runs against a live server when `RONGO_TEST_URI` is set, e.g.
    /// `RONGO_TEST_URI=mongodb://localhost:27017 cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn live_round_trip() {
        let uri = std::env::var("RONGO_TEST_URI").expect("set RONGO_TEST_URI");
        let out = runtime().block_on(async move {
            let (m, info) = Mongo::connect(&uri).await?;
            assert!(info.max_wire_version > 0);
            let ns = Namespace::new("rongo_test", format!("c{}", std::process::id()));
            m.create_collection(&ns).await?;
            m.insert_many(&ns, vec![doc! {"_id": 1, "a": 1}, doc! {"_id": 2, "a": 2}]).await?;
            let r = m.find(&ns, FindQuery { filter: doc! {"a": {"$gt": 1}}, limit: 10, ..Default::default() }).await?;
            assert_eq!(r.docs.len(), 1);
            assert_eq!(r.total, Some(1));
            m.replace_one(&ns, Bson::Int32(2), doc! {"a": 20}).await?;
            assert!(m.replace_one(&ns, Bson::Int32(2), doc! {"_id": 3}).await.is_err());
            let agg = m.aggregate(&ns, vec![doc! {"$match": {"a": 20}}], Some(PREVIEW_LIMIT)).await?;
            assert_eq!(agg[0].get_i32("_id")?, 2);
            let name = m.create_index(&ns, NewIndex { keys: doc! {"a": 1}, unique: true, ..Default::default() }).await?;
            let idx = m.indexes(&ns).await?;
            assert!(idx.iter().any(|i| i.name == name && i.unique));
            m.drop_index(&ns, &name).await?;
            // Export and bulk delete by filter.
            m.insert_many(&ns, vec![doc! {"_id": 10, "bulk": true, "v": 1}, doc! {"_id": 11, "bulk": true, "v": 2}]).await?;
            let dir = std::env::temp_dir().join(format!("rongo-export-{}", std::process::id()));
            std::fs::create_dir_all(&dir)?;
            let progress = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
            let q = FindQuery { filter: doc! {"bulk": true}, sort: Some(doc! {"_id": -1}), ..Default::default() };
            let json = dir.join("out.json");
            let n = m.export(&ns, q.clone(), crate::export::Format::Json, json.clone(), progress.clone()).await?;
            assert_eq!(n, 2);
            let parsed: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&json)?)?;
            assert_eq!(parsed[0]["_id"], 11, "sort is applied");
            let csv = dir.join("out.csv");
            assert_eq!(m.export(&ns, q, crate::export::Format::Csv, csv.clone(), progress.clone()).await?, 2);
            assert!(std::fs::read_to_string(&csv)?.starts_with("_id,bulk,v\r\n11,true,2\r\n"));
            assert_eq!(progress.load(std::sync::atomic::Ordering::Relaxed), 4);
            assert!(!dir.join("out.json.part").exists());
            std::fs::remove_dir_all(&dir)?;
            assert_eq!(m.count(&ns, doc! {"bulk": true}).await?, 2);
            assert_eq!(m.delete_many(&ns, doc! {"bulk": true}).await?, 2);
            assert_eq!(m.count(&ns, doc! {"bulk": true}).await?, 0);

            m.delete_one(&ns, Bson::Int32(1)).await?;
            assert!(m.delete_one(&ns, Bson::Int32(1)).await.is_err());
            assert!(m.list_collections(&ns.db).await?.iter().any(|c| c.name == ns.coll));
            assert!(m.list_databases().await?.iter().any(|d| d.name == ns.db));
            assert_eq!(m.sample(&ns, 5).await?.len(), 1);
            m.drop_collection(&ns).await?;
            anyhow::Ok(())
        });
        out.unwrap();
    }
}
