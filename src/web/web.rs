//! What newer clients ask for over HTTP: guild emblems, settings that are kept
//! for the player, and the list of parties that look for members.
//!
//! Requests are forms (`multipart/form-data`) as rAthena's web server gets
//! them. A request counts only while its account is logged in, and with the
//! token the client got at login.

mod parties;

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::header::{CONTENT_TYPE, HeaderValue};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use rusthena_common::Shared;
use rusthena_common::db::WebKey;
use serde_json::{Map, Value as Json, json};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tracing::{debug, warn};

use parties::Parties;

const MOST_BYTES: usize = 300_000;
/// Settings of one character; the client sends a few thousand bytes.
const MOST_SETTINGS: usize = 100_000;
const MOST_EMBLEM: usize = 50_000;
/// Percent of an emblem that may be see-through, as in rAthena.
const MOST_TRANSPARENT: usize = 80;
/// From connecting to the end of the answer.
const TIME: Duration = Duration::from_secs(30);

/// Fields of a form by name.
struct Form(HashMap<String, Bytes>);

impl Form {
    fn text(&self, name: &str) -> anyhow::Result<&str> {
        let bytes = self.0.get(name).with_context(|| format!("no field {name}"))?;
        std::str::from_utf8(bytes).with_context(|| format!("{name} is not a text"))
    }

    fn number<T: std::str::FromStr<Err: std::error::Error + Send + Sync + 'static>>(
        &self,
        name: &str,
    ) -> anyhow::Result<T> {
        self.text(name)?.trim().parse().with_context(|| format!("{name} is not a usable number"))
    }

    fn flag(&self, name: &str) -> bool {
        self.number::<i64>(name).is_ok_and(|n| n != 0)
    }
}

struct Answer {
    kind: &'static str,
    body: Bytes,
}

impl From<Json> for Answer {
    fn from(json: Json) -> Self {
        Self { kind: "application/json", body: json.to_string().into() }
    }
}

type Reply = Result<Response<Full<Bytes>>, Infallible>;

fn reply(status: StatusCode, answer: Answer) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(answer.body));
    *response.status_mut() = status;
    response.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static(answer.kind));
    response
}

async fn serve_one<F: Future<Output = Reply>>(
    stream: TcpStream,
    answer: impl Fn(Request<Incoming>) -> F,
) -> anyhow::Result<()> {
    let connection = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(TIME)
        .keep_alive(false)
        .serve_connection(TokioIo::new(stream), service_fn(answer));
    Ok(tokio::time::timeout(TIME, connection).await.context("the request took too long")??)
}

/// Answers one request for `/metrics` with this text. This is for a port of its
/// own that players do not reach.
pub async fn serve_metrics(stream: TcpStream, text: impl Fn() -> String) -> anyhow::Result<()> {
    serve_one(stream, |request| {
        let known = request.method() == Method::GET && request.uri().path() == "/metrics";
        let response = match known {
            true => reply(StatusCode::OK, Answer { kind: "text/plain; version=0.0.4", body: text().into() }),
            false => reply(StatusCode::NOT_FOUND, Answer { kind: "text/plain", body: "Error".into() }),
        };
        std::future::ready(Ok(response))
    })
    .await
}

pub struct Web {
    shared: Arc<Shared>,
    parties: Parties,
    /// Settings are read, changed and written; two at once would lose one.
    saving: Mutex<()>,
}

impl Web {
    pub fn new(shared: Arc<Shared>) -> Arc<Self> {
        Arc::new(Self { shared, parties: Parties::default(), saving: Mutex::default() })
    }

    /// Answers one request and closes the connection.
    pub async fn serve(self: Arc<Self>, stream: TcpStream) -> anyhow::Result<()> {
        serve_one(stream, |request| self.answer(request)).await
    }

    async fn answer(&self, request: Request<Incoming>) -> Reply {
        let path = request.uri().path().to_owned();
        let (status, answer) = match self.handle(&path, request).await {
            Ok(Some(answer)) => (StatusCode::OK, answer),
            Ok(None) => (StatusCode::NOT_FOUND, Answer { kind: "text/plain", body: "Error".into() }),
            Err(e) => {
                debug!("{path}: {e:#}");
                (StatusCode::BAD_REQUEST, Answer { kind: "text/plain", body: "Error".into() })
            }
        };
        Ok(reply(status, answer))
    }

    async fn handle(&self, path: &str, request: Request<Incoming>) -> anyhow::Result<Option<Answer>> {
        if request.method() != Method::POST {
            return Ok(None);
        }
        let form = read(request).await?;
        let account: u32 = form.number("AID")?;
        // rAthena found that not every client sends the token to load settings.
        let token = if form.0.contains_key("AuthToken") { Some(form.text("AuthToken")?) } else { None };
        let loads_settings = matches!(path, "/userconfig/load" | "/charconfig/load" | "/MerchantStore/load");
        ensure!(token.is_some() || loads_settings, "no token");
        ensure!(self.shared.sessions.may_ask(account, token), "account {account} is not logged in with this token");

        let answer: Answer = match path {
            "/userconfig/load" => self.load(WebKey::new("user", account, 0, 0)).await?.into(),
            "/userconfig/save" => self.save(WebKey::new("user", account, 0, 0), &form, true).await?.into(),
            "/charconfig/load" => self.load(self.character(account, &form, "character", 0).await?).await?.into(),
            "/charconfig/save" => {
                self.save(self.character(account, &form, "character", 0).await?, &form, false).await?.into()
            }
            "/MerchantStore/load" => {
                self.load(self.character(account, &form, "shop", form.number("Type")?).await?).await?.into()
            }
            "/MerchantStore/save" => {
                let key = self.character(account, &form, "shop", form.number("Type")?).await?;
                let data = settings(&form)?;
                self.shared.db.web_set(&key, data.to_string().as_bytes()).await?;
                data.into()
            }
            "/emblem/download" => match self.shared.db.web_get(&emblem_of(form.number("GDID")?)).await? {
                Some((_, picture)) => {
                    let kind = if picture.starts_with(b"GIF") { "image/gif" } else { "image/bmp" };
                    Answer { kind, body: picture.into() }
                }
                None => return Ok(None),
            },
            "/emblem/upload" => self.upload(account, &form).await?.into(),
            _ => match path.strip_prefix("/party/") {
                Some(task) => match self.parties.answer(&self.shared, task, account, &form).await? {
                    Some(answer) => answer.into(),
                    None => return Ok(None),
                },
                None => return Ok(None),
            },
        };
        Ok(Some(answer))
    }

    /// Settings of a character, which has to be one of the account.
    async fn character(&self, account: u32, form: &Form, kind: &'static str, number: u8) -> anyhow::Result<WebKey> {
        let id = form.number("GID")?;
        let owned = self.shared.db.characters(account).await?.iter().any(|c| c.character.id == id);
        ensure!(owned, "character {id} is not one of account {account}");
        Ok(WebKey::new(kind, account, id, number))
    }

    async fn load(&self, key: WebKey) -> anyhow::Result<Json> {
        let mut found = match self.shared.db.web_get(&key).await? {
            Some((_, data)) => serde_json::from_slice(&data).context("the stored settings cannot be read")?,
            None => json!({}),
        };
        if let Some(fields) = found.as_object_mut() {
            fields.insert("Type".into(), 1.into());
        }
        Ok(found)
    }

    /// Adds what was sent to what is there. `null` removes a setting of an
    /// account and means "no change" for one of a character, as in rAthena.
    async fn save(&self, key: WebKey, form: &Form, null_removes: bool) -> anyhow::Result<Json> {
        let sent = settings(form)?;
        let _turn = self.saving.lock().await;
        let mut all = match self.shared.db.web_get(&key).await? {
            Some((_, data)) => serde_json::from_slice(&data).context("the stored settings cannot be read")?,
            None => json!({}),
        };
        merge(&mut all, sent, null_removes);
        let data = all.to_string();
        ensure!(data.len() <= MOST_SETTINGS, "too many settings");
        self.shared.db.web_set(&key, data.as_bytes()).await?;
        Ok(all)
    }

    /// The client tells everyone the new version afterwards, by a packet.
    async fn upload(&self, account: u32, form: &Form) -> anyhow::Result<Json> {
        let guild: u32 = form.number("GDID")?;
        let picture = form.0.get("Img").context("no field Img")?;
        check_emblem(form.text("ImgType")?, picture)?;
        let leader = self.shared.db.guild_leader(guild).await?.with_context(|| format!("there is no guild {guild}"))?;
        let characters = self.shared.db.characters(account).await?;
        if !characters.iter().any(|c| c.character.id == leader) {
            warn!("account {account} does not lead guild {guild} but sent an emblem");
            bail!("only for the leader");
        }
        let version = self.shared.db.web_set(&emblem_of(guild), picture).await?;
        Ok(json!({ "Type": 1, "version": version }))
    }
}

fn emblem_of(guild: u32) -> WebKey {
    WebKey::new("emblem", guild, 0, 0)
}

async fn read(request: Request<Incoming>) -> anyhow::Result<Form> {
    let kind = request.headers().get(CONTENT_TYPE).context("no content type")?.to_str()?.to_owned();
    let boundary = multer::parse_boundary(kind)?;
    let body = Limited::new(request.into_body(), MOST_BYTES).into_data_stream();
    let mut parts = multer::Multipart::new(body, boundary);
    let mut fields = HashMap::new();
    while let Some(part) = parts.next_field().await? {
        if let Some(name) = part.name().map(str::to_owned) {
            fields.insert(name, part.bytes().await?);
        }
    }
    Ok(Form(fields))
}

fn settings(form: &Form) -> anyhow::Result<Json> {
    if !form.0.contains_key("data") {
        return Ok(Json::Object(Map::new()));
    }
    let data = form.text("data")?;
    ensure!(data.len() <= MOST_SETTINGS, "too many settings");
    let data: Json = serde_json::from_str(data).context("the settings cannot be read")?;
    ensure!(data.is_object(), "the settings have no names");
    Ok(data)
}

fn merge(into: &mut Json, from: Json, null_removes: bool) {
    let Json::Object(from) = from else {
        if null_removes || !from.is_null() {
            *into = from;
        }
        return;
    };
    if !into.is_object() {
        *into = json!({});
    }
    let Some(fields) = into.as_object_mut() else { return };
    for (name, value) in from {
        if !value.is_null() {
            merge(fields.entry(name).or_insert(Json::Null), value, null_removes);
        } else if null_removes {
            fields.remove(&name);
        }
    }
}

/// What this lets through is shown by the clients of everyone else.
fn check_emblem(kind: &str, picture: &[u8]) -> anyhow::Result<()> {
    ensure!(picture.len() <= MOST_EMBLEM, "the emblem is too big");
    match kind {
        "GIF" => ensure!(picture.starts_with(b"GIF8"), "this is no GIF"),
        "BMP" => {
            ensure!(picture.starts_with(b"BM") && picture.len() > 54, "this is no BMP");
            let number = |at: usize| u32::from_le_bytes([0, 1, 2, 3].map(|i| picture[at + i])) as usize;
            ensure!(number(2) == picture.len(), "the size in the file is wrong");
            let pixels = picture.get(number(10)..).filter(|p| !p.is_empty()).context("there is no picture inside")?;
            let depth = u16::from_le_bytes([picture[28], picture[29]]);
            if depth == 24 {
                // Magenta is what the client leaves out.
                let clear = pixels.chunks_exact(3).filter(|p| *p == [255, 0, 255]).count();
                ensure!(clear * 300 / pixels.len() <= MOST_TRANSPARENT, "hardly anything of the emblem can be seen");
            }
        }
        other => bail!("{other:?} is no kind of picture"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_merged_as_in_rathena() {
        let old = json!({ "keys": { "a": 1, "b": 2 }, "list": [1, 2], "x": 1 });
        let new = json!({ "keys": { "b": null, "c": { "d": null, "e": 3 } }, "list": [3], "x": null });
        let mut account = old.clone();
        merge(&mut account, new.clone(), true);
        assert_eq!(account, json!({ "keys": { "a": 1, "c": { "e": 3 } }, "list": [3] }));
        let mut character = old;
        merge(&mut character, new, false);
        assert_eq!(character, json!({ "keys": { "a": 1, "b": 2, "c": { "e": 3 } }, "list": [3], "x": 1 }));
    }

    #[test]
    fn only_pictures_are_emblems() {
        let bmp = |pixels: &[u8]| {
            let mut file = b"BM".to_vec();
            file.extend((54 + pixels.len() as u32).to_le_bytes());
            file.extend([0; 4]);
            file.extend(54u32.to_le_bytes());
            file.resize(54, 0);
            file[28] = 24;
            file.extend(pixels);
            file
        };
        check_emblem("BMP", &bmp(&[7; 1728])).unwrap();
        check_emblem("GIF", b"GIF89a...").unwrap();
        let clear: Vec<u8> = [255, 0, 255].repeat(576);
        let mut cut = bmp(&[7; 1728]);
        cut.pop();
        let mut outside = bmp(&[7; 30]);
        outside[10..14].fill(0xff);
        for (kind, bad) in [
            ("BMP", bmp(&clear)),
            ("BMP", cut),
            ("BMP", outside),
            ("BMP", b"BM".to_vec()),
            ("GIF", b"MZ".to_vec()),
            ("EXE", bmp(&[7; 30])),
            ("GIF", [&b"GIF89a"[..], &[0; MOST_EMBLEM]].concat()),
        ] {
            assert!(check_emblem(kind, &bad).is_err(), "{kind} {}", bad.len());
        }
    }
}
