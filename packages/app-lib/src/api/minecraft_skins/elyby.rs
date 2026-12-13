//! Skins of Ely.by accounts.
//!
//! Ely.by has no public API for changing a skin, so the launcher does what the site itself does:
//! uploads the file to the site's catalog and puts it on. This needs the site session, which is
//! separate from the OAuth token used to play. The user signs in on the real site in a window of
//! the launcher; only the resulting `ely.by` cookies get here, and they are never stored.

use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};

use bytes::Bytes;
use futures::StreamExt;
use reqwest::{Method, RequestBuilder, header};
use serde::Deserialize;
use sha2::Digest;

use super::{Skin, SkinSource, UrlOrBlob, assets, is_bundled_skin, png_util};
use crate::{
    ErrorKind, State,
    state::{
        Credentials, MinecraftSkinVariant, minecraft_skins::CustomMinecraftSkin,
    },
    util::fetch::{INSECURE_REQWEST_CLIENT, REQWEST_CLIENT},
};

pub const SITE: &str = "https://ely.by";
const ACCOUNT_TYPE: &str = "elyby";
const MAX_FILE_SIZE: usize = 196_608;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

pub(super) fn is_elyby(credentials: &Credentials) -> bool {
    credentials.account_type == ACCOUNT_TYPE
}

/// Nickname of the selected account if it is an Ely.by one.
pub async fn selected_account() -> crate::Result<Option<String>> {
    let state = State::get().await?;
    Ok(Credentials::get_active(&state.pool)
        .await?
        .filter(is_elyby)
        .map(|credentials| credentials.offline_profile.name))
}

fn error(message: impl Into<String>) -> crate::Error {
    ErrorKind::InputError(message.into()).into()
}

// ---------- The skin the player wears ----------

struct WornSkin {
    blob: Bytes,
    variant: MinecraftSkinVariant,
    key: String,
}

#[derive(Deserialize)]
struct Textures {
    #[serde(rename = "SKIN")]
    skin: Option<Texture>,
}

#[derive(Deserialize)]
struct Texture {
    url: String,
    metadata: Option<TextureMetadata>,
}

#[derive(Deserialize)]
struct TextureMetadata {
    model: Option<String>,
}

async fn worn_skin(nickname: &str) -> crate::Result<Option<WornSkin>> {
    let response = REQWEST_CLIENT
        .get(format!(
            "https://skinsystem.ely.by/textures/{}",
            urlencoding::encode(nickname)
        ))
        .header(header::CACHE_CONTROL, "no-cache")
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await?;
    // 204 and 404 mean that the player has no skin.
    if response.status() != reqwest::StatusCode::OK {
        if response.status().is_server_error() {
            response.error_for_status()?;
        }
        return Ok(None);
    }
    let Some(texture) = response.json::<Textures>().await?.skin else {
        return Ok(None);
    };
    // The skin system gives plain http links.
    let blob = INSECURE_REQWEST_CLIENT
        .get(texture.url.replacen("http://", "https://", 1))
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    let slim = texture
        .metadata
        .and_then(|metadata| metadata.model)
        .is_some_and(|model| model == "slim");
    Ok(Some(WornSkin {
        key: pixels_key(&blob).await?,
        blob,
        variant: if slim {
            MinecraftSkinVariant::Slim
        } else {
            MinecraftSkinVariant::Classic
        },
    }))
}

/// The same picture gives the same key even when the site has saved the file anew.
async fn pixels_key(blob: &Bytes) -> crate::Result<String> {
    let normalized =
        png_util::normalize_skin_texture(&UrlOrBlob::Blob(blob.clone()))
            .await?;
    Ok(format!("{:x}", sha2::Sha256::digest(&normalized)))
}

async fn skin_blob(skin: &Skin) -> crate::Result<Bytes> {
    let mut chunks =
        std::pin::pin!(png_util::url_to_data_stream(&skin.texture).await?);
    let mut blob = Vec::new();
    while let Some(chunk) = chunks.next().await {
        blob.extend_from_slice(&chunk?);
    }
    Ok(blob.into())
}

/// Saved and default skins, with the one worn on Ely.by marked as equipped.
pub(super) async fn available_skins(
    state: &State,
    credentials: &Credentials,
) -> crate::Result<Vec<Skin>> {
    let profile = &credentials.offline_profile;
    let mut worn = worn_skin(&profile.name).await.unwrap_or_else(|error| {
        tracing::warn!("Could not load the Ely.by skin: {error}");
        None
    });
    let mut skins = Vec::new();

    let saved = CustomMinecraftSkin::get_all(profile.id, &state.pool)
        .await?
        .collect::<Vec<_>>()
        .await;
    for skin in saved {
        if is_bundled_skin(&skin.texture_key, skin.variant) {
            continue;
        }
        let blob: Bytes = skin.texture_blob(&state.pool).await?.into();
        let Some(texture) = png_util::blob_to_data_url(&blob) else {
            continue;
        };
        let key = pixels_key(&blob).await.ok();
        let equipped = worn.take_if(|worn| Some(&worn.key) == key.as_ref());
        skins.push(Skin {
            texture_key: skin.texture_key.into(),
            name: None,
            section: None,
            variant: equipped
                .as_ref()
                .map_or(skin.variant, |worn| worn.variant),
            cape_id: None,
            texture,
            source: SkinSource::Custom,
            is_equipped: equipped.is_some(),
        });
    }

    for skin in assets::DEFAULT_SKINS.iter() {
        let is_equipped = match &worn {
            Some(current) if current.variant == skin.variant => {
                pixels_key(&skin_blob(skin).await?).await? == current.key
            }
            _ => false,
        };
        if is_equipped {
            worn = None;
        }
        skins.push(Skin {
            is_equipped,
            ..skin.clone()
        });
    }

    // Keep a skin chosen on the site visible even if the launcher has never saved it.
    if let Some(worn) = worn
        && let Some(texture) = png_util::blob_to_data_url(&worn.blob)
    {
        skins.push(Skin {
            texture_key: worn.key.into(),
            name: None,
            section: None,
            variant: worn.variant,
            cape_id: None,
            texture,
            source: SkinSource::CustomExternal,
            is_equipped: true,
        });
    }
    Ok(skins)
}

// ---------- The site ----------

#[derive(Debug, Deserialize, PartialEq, Eq)]
pub struct SiteUser {
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub nickname: String,
}

/// Answer of the site's own endpoints; errors come with status 200.
#[derive(Debug, Default, Deserialize)]
struct SiteAnswer {
    text: Option<String>,
    error: Option<serde_json::Value>,
    url: Option<String>,
}

impl SiteAnswer {
    fn failed(&self) -> bool {
        match &self.error {
            None
            | Some(serde_json::Value::Null | serde_json::Value::Bool(false)) => {
                false
            }
            Some(serde_json::Value::String(code)) => {
                !code.is_empty() && !code.contains("success")
            }
            Some(_) => true,
        }
    }

    fn message(&self) -> String {
        if self
            .error
            .as_ref()
            .is_some_and(|code| code == "error_login")
        {
            return "Сессия Ely.by закончилась. Нажмите «Применить» ещё раз, чтобы войти."
                .to_string();
        }
        let text = strip_tags(self.text.as_deref().unwrap_or_default());
        if text.is_empty() {
            "Сайт Ely.by не принял скин.".to_string()
        } else {
            format!("Ely.by: {text}")
        }
    }
}

fn strip_tags(html: &str) -> String {
    let mut inside = false;
    html.chars()
        .filter(|&c| {
            match c {
                '<' => inside = true,
                '>' if inside => {
                    inside = false;
                    return false;
                }
                _ => {}
            }
            !inside
        })
        .collect::<String>()
        .trim()
        .to_string()
}

/// Id from a link like `/skins/s123` or `https://ely.by/skins/s123/edit`.
fn skin_id(url: &str) -> Option<u64> {
    let (_, rest) = url.split_once("/skins/s")?;
    let digits: String =
        rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok().filter(|id| *id > 0)
}

fn parse_site_user(page: &str) -> Option<SiteUser> {
    let (_, rest) = page.split_once("service.currentUser")?;
    let json = &rest[rest.find('{')?..];
    serde_json::Deserializer::from_str(json)
        .into_iter::<SiteUser>()
        .next()?
        .ok()
        .filter(|user| user.id > 0)
}

fn site_request(method: Method, path: &str, cookies: &str) -> RequestBuilder {
    REQWEST_CLIENT
        .request(method, format!("{SITE}{path}"))
        .header(header::COOKIE, cookies)
        .header(header::REFERER, format!("{SITE}/skins/add"))
        .header(header::ORIGIN, SITE)
        .header("X-Requested-With", "XMLHttpRequest")
        .header(header::ACCEPT, "application/json, text/html;q=0.9")
        .timeout(REQUEST_TIMEOUT)
}

async fn site_answer(request: RequestBuilder) -> crate::Result<SiteAnswer> {
    let response = request.send().await?.error_for_status()?;
    let body = response.text().await?;
    // Success may come without a body.
    Ok(if body.trim().is_empty() {
        SiteAnswer::default()
    } else {
        serde_json::from_str(&body).map_err(|_| {
            error(
                "Сайт Ely.by ответил не так, как ожидалось. Попробуйте позже.",
            )
        })?
    })
}

/// Who is signed in on the site with these cookies.
pub async fn site_user(cookies: &str) -> crate::Result<Option<SiteUser>> {
    if cookies.is_empty() {
        return Ok(None);
    }
    let page = site_request(Method::GET, "/skins/add", cookies)
        .header(header::ACCEPT, "text/html")
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    Ok(parse_site_user(&page))
}

async fn upload(cookies: &str, blob: Bytes) -> crate::Result<u64> {
    let file = reqwest::multipart::Part::stream(blob)
        .file_name("skin.png")
        .mime_str("image/png")?;
    let answer = site_answer(
        site_request(Method::POST, "/api/legacy/skins", cookies)
            .multipart(reqwest::multipart::Form::new().part("file", file)),
    )
    .await?;
    // The site can refuse a duplicate and link to the skin it already has.
    if let Some(id) = answer.url.as_deref().and_then(skin_id) {
        return Ok(id);
    }
    Err(error(answer.message()))
}

/// Puts on a skin of the catalog; 0 takes the current one off.
async fn put_on(cookies: &str, id: u64) -> crate::Result<()> {
    let answer = site_answer(
        site_request(Method::PUT, "/api/legacy/users/skin", cookies)
            .form(&[("skinId", id)]),
    )
    .await?;
    if answer.failed() {
        return Err(error(answer.message()));
    }
    Ok(())
}

/// Uploaded skins by the key of their picture, so that wearing a skin again does not add another
/// copy to the public catalog.
async fn uploaded_path() -> crate::Result<PathBuf> {
    Ok(State::get()
        .await?
        .directories
        .settings_dir
        .join("elyby_skins.json"))
}

async fn read_uploaded(path: &PathBuf) -> HashMap<String, u64> {
    tokio::fs::read(path)
        .await
        .ok()
        .and_then(|data| serde_json::from_slice(&data).ok())
        .unwrap_or_default()
}

/// Whether the skin system already gives the new picture, and its model.
async fn confirm(nickname: &str, key: &str) -> Option<MinecraftSkinVariant> {
    for attempt in 0..5 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(1500)).await;
        }
        if let Ok(Some(worn)) = worn_skin(nickname).await
            && worn.key == key
        {
            return Some(worn.variant);
        }
    }
    None
}

/// Makes the skin current on Ely.by.
pub async fn wear(
    nickname: &str,
    cookies: &str,
    skin: &Skin,
) -> crate::Result<()> {
    let blob = skin_blob(skin).await?;
    let key = pixels_key(&blob).await?;
    let path = uploaded_path().await?;
    let mut uploaded = read_uploaded(&path).await;

    let mut id = uploaded.get(&key).copied();
    if let Some(known) = id
        && let Err(error) = put_on(cookies, known).await
    {
        // It may have been deleted on the site.
        tracing::info!("Uploading the Ely.by skin again: {error}");
        id = None;
    }
    let id = match id {
        Some(id) => id,
        None => {
            let file = if blob.len() > MAX_FILE_SIZE {
                png_util::normalize_skin_texture(&UrlOrBlob::Blob(blob)).await?
            } else {
                blob
            };
            let id = upload(cookies, file).await?;
            put_on(cookies, id).await?;
            uploaded.insert(key.clone(), id);
            if let Err(error) =
                tokio::fs::write(&path, serde_json::to_vec(&uploaded)?).await
            {
                tracing::warn!("Could not remember the Ely.by skin: {error}");
            }
            id
        }
    };

    let warning = match confirm(nickname, &key).await {
        None => Some(
            "Скин отправлен на Ely.by, но сервер скинов пока отдаёт старый. Обычно он обновляется за несколько минут."
                .to_string(),
        ),
        Some(variant)
            if skin.variant != MinecraftSkinVariant::Unknown
                && variant != skin.variant =>
        {
            Some(format!(
                "Скин надет, но Ely.by определил другую толщину рук. Её можно изменить на странице {SITE}/skins/s{id}/edit."
            ))
        }
        Some(_) => None,
    };
    if let Some(warning) = warning {
        crate::event::emit::emit_warning(&warning).await?;
    }
    Ok(())
}

pub async fn take_off(cookies: &str) -> crate::Result<()> {
    put_on(cookies, 0).await
}

/// Saves a new skin in the launcher and returns it, ready for [`wear`].
pub async fn save(
    texture_blob: Bytes,
    variant: MinecraftSkinVariant,
) -> crate::Result<Skin> {
    let texture: Arc<url::Url> = png_util::blob_to_data_url(&texture_blob)
        .ok_or(ErrorKind::InvalidPng)?;
    let skin = Skin {
        texture_key: super::local_skin_texture_key(&texture_blob),
        name: None,
        section: None,
        variant,
        cape_id: None,
        texture,
        source: SkinSource::Custom,
        is_equipped: true,
    };
    super::save_custom_skin(skin, texture_blob, variant, None, false).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skin_elyby_reads_signed_in_user() {
        let page = r#"<script>alight.service.currentUser = {"id":42,"nickname":"Eden","skin":{"id":7}};
            alight.service.x = {};</script>"#;
        assert_eq!(
            parse_site_user(page),
            Some(SiteUser {
                id: 42,
                nickname: "Eden".to_string()
            })
        );
        let guest = r#"alight.service.currentUser = {"id":0,"skin":{}};"#;
        assert_eq!(parse_site_user(guest), None);
        assert_eq!(parse_site_user("<html></html>"), None);
    }

    #[test]
    fn skin_elyby_reads_skin_id() {
        assert_eq!(skin_id("/skins/s123"), Some(123));
        assert_eq!(skin_id("https://ely.by/skins/s45/edit?x=1"), Some(45));
        assert_eq!(skin_id("/skins/add"), None);
        assert_eq!(skin_id("/skins/s0"), None);
    }

    #[test]
    fn skin_elyby_reads_site_answers() {
        let answer = |json: &str| {
            serde_json::from_str::<SiteAnswer>(json).expect("valid answer")
        };
        assert!(!answer(r#"{"url":"/skins/s1"}"#).failed());
        assert!(!answer(r#"{"error":"success_upload"}"#).failed());
        let signed_out = answer(r#"{"text":"x","error":"error_login"}"#);
        assert!(signed_out.failed());
        assert!(signed_out.message().contains("Сессия"));
        let refused =
            answer(r#"{"text":"<b>Плохой</b> скин","error":"error_skin"}"#);
        assert_eq!(refused.message(), "Ely.by: Плохой скин");
    }

    #[tokio::test]
    async fn skin_elyby_key_ignores_file_encoding() {
        let skin = &assets::DEFAULT_SKINS[0];
        let blob = skin_blob(skin).await.unwrap();
        let saved_again =
            png_util::normalize_skin_texture(&UrlOrBlob::Blob(blob.clone()))
                .await
                .unwrap();
        assert_ne!(blob, saved_again);
        assert_eq!(
            pixels_key(&blob).await.unwrap(),
            pixels_key(&saved_again).await.unwrap()
        );
    }

    /// Needs the network: `cargo test -p theseus --lib skin_elyby_live -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn skin_elyby_live() {
        let worn = worn_skin("erickskrauch").await.unwrap();
        assert!(worn.is_some());
        assert!(worn_skin("no such player 404").await.unwrap().is_none());
        assert_eq!(site_user("a=b").await.unwrap(), None);
        let guest = site_answer(
            site_request(Method::PUT, "/api/legacy/users/skin", "a=b")
                .form(&[("skinId", 0)]),
        )
        .await
        .unwrap();
        assert!(guest.failed());
        assert!(guest.message().contains("Сессия"));
    }
}
