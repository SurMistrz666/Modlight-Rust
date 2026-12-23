//! A stand-in for an S3 server, in memory, on a port of its own of 127.0.0.1:
//! enough of the protocol for the storage driver and the tus store, for tests
//! that are to run where no MinIO does. Signatures are not looked at.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, Response, StatusCode};
use http_body_util::BodyExt;
use modlight_server::storage::s3::S3Config;

pub const BUCKET: &str = "shared-bucket";

#[derive(Clone, Default)]
struct Object {
    data: Vec<u8>,
    meta: Vec<(String, String)>,
}

pub struct Multipart {
    pub key: String,
    pub initiated: chrono::DateTime<chrono::Utc>,
    parts: BTreeMap<u32, Vec<u8>>,
}

#[derive(Default)]
struct Bucket {
    objects: BTreeMap<String, Object>,
    uploads: BTreeMap<String, Multipart>,
    /// The one object that cannot be deleted for now.
    held: Option<String>,
}

#[derive(Clone, Default)]
pub struct FakeS3 {
    bucket: Arc<Mutex<Bucket>>,
    pub endpoint: String,
}

impl FakeS3 {
    pub async fn start() -> FakeS3 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let fake = FakeS3 { endpoint, ..Default::default() };
        let app = axum::Router::new().fallback(answer).with_state(fake.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        fake
    }

    pub fn config(&self, prefix: Option<&str>) -> S3Config {
        S3Config {
            endpoint: Some(self.endpoint.clone()),
            region: "auto".into(),
            bucket: BUCKET.into(),
            access_key_id: "test".into(),
            secret_access_key: "test".into(),
            force_path_style: true,
            prefix: prefix.map(str::to_string),
        }
    }

    /// Every key in the bucket, sorted.
    pub fn keys(&self) -> Vec<String> {
        self.bucket.lock().unwrap().objects.keys().cloned().collect()
    }

    /// The keys of the multipart uploads still open, sorted.
    pub fn open_uploads(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.bucket.lock().unwrap().uploads.values().map(|u| u.key.clone()).collect();
        keys.sort();
        keys
    }

    /// The keys of the objects that are exactly `data`.
    pub fn holding(&self, data: &[u8]) -> Vec<String> {
        let bucket = self.bucket.lock().unwrap();
        bucket.objects.iter().filter(|(_, o)| o.data == data).map(|(key, _)| key.clone()).collect()
    }

    /// From now on `key` is not deleted when asked (403), or every key is again.
    pub fn hold(&self, key: Option<&str>) {
        self.bucket.lock().unwrap().held = key.map(str::to_string);
    }

    pub fn put(&self, key: &str, data: &[u8]) {
        let object = Object { data: data.to_vec(), meta: Vec::new() };
        self.bucket.lock().unwrap().objects.insert(key.to_string(), object);
    }

    /// A multipart upload somebody began `days` ago and has not finished.
    pub fn begun_days_ago(&self, key: &str, days: i64) {
        let initiated = chrono::Utc::now() - chrono::Duration::days(days);
        let upload = Multipart { key: key.to_string(), initiated, parts: BTreeMap::new() };
        self.bucket.lock().unwrap().uploads.insert(format!("begun-{key}"), upload);
    }
}

fn xml(status: StatusCode, body: String) -> Response<Body> {
    let body = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n{body}");
    Response::builder().status(status).header("content-type", "application/xml").body(Body::from(body)).unwrap()
}

fn missing(code: &str) -> Response<Body> {
    xml(StatusCode::NOT_FOUND, format!("<Error><Code>{code}</Code><Message>The {code} test answer.</Message></Error>"))
}

fn empty(status: StatusCode) -> Response<Body> {
    Response::builder().status(status).body(Body::empty()).unwrap()
}

/// The bytes of an `aws-chunked` body: `<hex size>[;extensions]\r\n<data>\r\n`, a chunk of 0.
fn unchunk(headers: &HeaderMap, body: Bytes) -> Vec<u8> {
    let streaming =
        headers.get("x-amz-content-sha256").and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("STREAMING-"));
    if !streaming {
        return body.to_vec();
    }
    let (mut out, mut rest) = (Vec::new(), &body[..]);
    loop {
        let end = rest.windows(2).position(|w| w == b"\r\n").expect("a chunk header");
        let header = std::str::from_utf8(&rest[..end]).unwrap();
        let size = usize::from_str_radix(header.split(';').next().unwrap(), 16).unwrap();
        rest = &rest[end + 2..];
        if size == 0 {
            return out;
        }
        out.extend_from_slice(&rest[..size]);
        rest = &rest[size + 2..];
    }
}

async fn answer(State(fake): State<FakeS3>, req: Request) -> Response<Body> {
    let (parts, body) = req.into_parts();
    let body = unchunk(&parts.headers, body.collect().await.unwrap().to_bytes());
    let path = percent_encoding::percent_decode_str(parts.uri.path()).decode_utf8_lossy().into_owned();
    let key = path.trim_start_matches('/').strip_prefix(BUCKET).unwrap_or_default().trim_start_matches('/').to_string();
    let query: BTreeMap<String, String> =
        url::form_urlencoded::parse(parts.uri.query().unwrap_or("").as_bytes()).into_owned().collect();
    let asked = |name: &str| query.get(name).cloned();
    let prefix = asked("prefix").unwrap_or_default();
    let mut bucket = fake.bucket.lock().unwrap();
    let iso = |at: chrono::DateTime<chrono::Utc>| at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    match (&parts.method, key.as_str()) {
        (&Method::GET, "") if query.contains_key("uploads") => {
            let uploads: String = bucket
                .uploads
                .iter()
                .filter(|(_, u)| u.key.starts_with(&prefix))
                .map(|(id, u)| {
                    let at = iso(u.initiated);
                    format!("<Upload><Key>{}</Key><UploadId>{id}</UploadId><Initiated>{at}</Initiated></Upload>", u.key)
                })
                .collect();
            let body = format!("<IsTruncated>false</IsTruncated>{uploads}");
            xml(StatusCode::OK, format!("<ListMultipartUploadsResult>{body}</ListMultipartUploadsResult>"))
        }
        (&Method::GET, "") => {
            let found: String = bucket
                .objects
                .iter()
                .filter(|(key, _)| key.starts_with(&prefix))
                .map(|(key, o)| format!("<Contents><Key>{key}</Key><Size>{}</Size></Contents>", o.data.len()))
                .collect();
            let body = format!("<IsTruncated>false</IsTruncated>{found}");
            xml(StatusCode::OK, format!("<ListBucketResult>{body}</ListBucketResult>"))
        }
        (&Method::POST, "") => {
            let asked = String::from_utf8(body).unwrap();
            let keys = asked.split("<Key>").skip(1).filter_map(|s| s.split("</Key>").next());
            let deleted: String = keys
                .map(|key| {
                    bucket.objects.remove(key);
                    format!("<Deleted><Key>{key}</Key></Deleted>")
                })
                .collect();
            xml(StatusCode::OK, format!("<DeleteResult>{deleted}</DeleteResult>"))
        }
        (&Method::POST, _) if query.contains_key("uploads") => {
            let id = format!("upload-{}", bucket.uploads.len() + rand::random::<u16>() as usize);
            let upload = Multipart { key: key.clone(), initiated: chrono::Utc::now(), parts: BTreeMap::new() };
            bucket.uploads.insert(id.clone(), upload);
            let body = format!("<Bucket>{BUCKET}</Bucket><Key>{key}</Key><UploadId>{id}</UploadId>");
            xml(StatusCode::OK, format!("<InitiateMultipartUploadResult>{body}</InitiateMultipartUploadResult>"))
        }
        (method, _) if query.contains_key("uploadId") => {
            let id = asked("uploadId").unwrap();
            let Some(upload) = bucket.uploads.get_mut(&id).filter(|u| u.key == key) else {
                return missing("NoSuchUpload");
            };
            match *method {
                Method::PUT => {
                    let number: u32 = asked("partNumber").unwrap().parse().unwrap();
                    upload.parts.insert(number, body);
                    Response::builder().header("etag", format!("\"part-{number}\"")).body(Body::empty()).unwrap()
                }
                Method::GET => {
                    let at = iso(chrono::Utc::now());
                    let one = |(n, data): (&u32, &Vec<u8>)| {
                        let size = data.len();
                        format!(
                            "<Part><PartNumber>{n}</PartNumber><ETag>\"part-{n}\"</ETag><Size>{size}</Size><LastModified>{at}</LastModified></Part>"
                        )
                    };
                    let parts: String = upload.parts.iter().map(one).collect();
                    let body = format!("<IsTruncated>false</IsTruncated>{parts}");
                    xml(StatusCode::OK, format!("<ListPartsResult>{body}</ListPartsResult>"))
                }
                Method::POST => {
                    let done = bucket.uploads.remove(&id).unwrap();
                    let data = done.parts.into_values().flatten().collect();
                    bucket.objects.insert(key.clone(), Object { data, meta: Vec::new() });
                    let body = format!("<Bucket>{BUCKET}</Bucket><Key>{key}</Key><ETag>\"whole\"</ETag>");
                    xml(
                        StatusCode::OK,
                        format!("<CompleteMultipartUploadResult>{body}</CompleteMultipartUploadResult>"),
                    )
                }
                _ => {
                    bucket.uploads.remove(&id);
                    empty(StatusCode::NO_CONTENT)
                }
            }
        }
        (&Method::PUT, _) => {
            let meta = parts
                .headers
                .iter()
                .filter(|(name, _)| name.as_str().starts_with("x-amz-meta-"))
                .map(|(name, value)| (name.to_string(), value.to_str().unwrap().to_string()))
                .collect();
            bucket.objects.insert(key, Object { data: body, meta });
            Response::builder().header("etag", "\"whole\"").body(Body::empty()).unwrap()
        }
        (&Method::DELETE, _) if bucket.held.as_ref() == Some(&key) => {
            let refusal = "<Error><Code>AccessDenied</Code><Message>Not now.</Message></Error>";
            xml(StatusCode::FORBIDDEN, refusal.to_string())
        }
        (&Method::DELETE, _) => {
            bucket.objects.remove(&key);
            empty(StatusCode::NO_CONTENT)
        }
        (method, _) => {
            let Some(object) = bucket.objects.get(&key) else {
                return if method == Method::HEAD { empty(StatusCode::NOT_FOUND) } else { missing("NoSuchKey") };
            };
            let whole = object.data.len();
            let range = parts.headers.get("range").and_then(|v| v.to_str().ok()).and_then(|v| {
                let (from, to) = v.strip_prefix("bytes=")?.split_once('-')?;
                Some((from.parse::<usize>().ok()?, to.parse::<usize>().ok()?.min(whole.saturating_sub(1))))
            });
            let mut res = Response::builder().header("etag", "\"whole\"");
            for (name, value) in &object.meta {
                res = res.header(name, value);
            }
            let data = match range {
                Some((from, to)) if from < whole => {
                    res = res.status(StatusCode::PARTIAL_CONTENT);
                    res = res.header("content-range", format!("bytes {from}-{to}/{whole}"));
                    object.data[from..=to].to_vec()
                }
                _ => object.data.clone(),
            };
            res = res.header("content-length", data.len());
            res.body(if method == Method::HEAD { Body::empty() } else { Body::from(data) }).unwrap()
        }
    }
}
