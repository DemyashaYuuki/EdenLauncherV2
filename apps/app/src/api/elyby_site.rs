//! Sign-in window of the Ely.by site, used to change the skin of an Ely.by account.

use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager, Runtime, Url, WebviewWindow};
use theseus::minecraft_skins::elyby::{self, SITE, SiteUser};

use crate::api::Result;

const WINDOW: &str = "elyby-site";
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10 * 60);

fn error(message: impl Into<String>) -> theseus::Error {
    theseus::ErrorKind::InputError(message.into()).into()
}

fn cookies<R: Runtime>(window: &WebviewWindow<R>) -> Result<String> {
    let site = Url::parse(SITE).expect("valid site address");
    Ok(window
        .cookies_for_url(site)?
        .iter()
        .map(|cookie| format!("{}={}", cookie.name(), cookie.value()))
        .collect::<Vec<_>>()
        .join("; "))
}

fn same_account(user: &SiteUser, nickname: &str) -> bool {
    user.nickname.to_lowercase() == nickname.to_lowercase()
}

/// Cookies of the site session of this player. Windows of the launcher share one cookie store, so
/// the sign-in window is shown only when there is no session yet or it belongs to someone else.
pub async fn session<R: Runtime>(
    app: &AppHandle<R>,
    nickname: &str,
) -> Result<String> {
    if let Some(main) = app.get_webview_window("main") {
        let cookies = cookies(&main)?;
        match elyby::site_user(&cookies).await? {
            Some(user) if same_account(&user, nickname) => return Ok(cookies),
            Some(user) => {
                return Err(error(format!(
                    "На сайте Ely.by открыт аккаунт {}, а в лаунчере выбран {nickname}. Выйдите из аккаунта на сайте (кнопка «Сайт Ely.by») и примените скин ещё раз.",
                    user.nickname
                ))
                .into());
            }
            None => {}
        }
    }
    sign_in(app, nickname).await
}

/// Opens a page of the site in the launcher, with the same session that is used to change skins.
pub fn open<R: Runtime>(
    app: &AppHandle<R>,
    path: &str,
) -> Result<WebviewWindow<R>> {
    let url = Url::parse(&format!("{SITE}{path}"))
        .map_err(|_| error("Неверный адрес сайта Ely.by."))?;
    if let Some(window) = app.get_webview_window(WINDOW) {
        window.navigate(url)?;
        window.set_focus()?;
        return Ok(window);
    }
    Ok(tauri::WebviewWindowBuilder::new(
        app,
        WINDOW,
        tauri::WebviewUrl::External(url),
    )
    .title("Ely.by")
    .inner_size(1000.0, 760.0)
    .center()
    .build()?)
}

async fn sign_in<R: Runtime>(
    app: &AppHandle<R>,
    nickname: &str,
) -> Result<String> {
    let window = open(app, "/authorization/login")?;
    let started = Instant::now();
    let mut checked = String::new();

    while started.elapsed() < SIGN_IN_TIMEOUT {
        tokio::time::sleep(Duration::from_millis(700)).await;
        if app.get_webview_window(WINDOW).is_none() {
            return Err(
                error("Окно входа в Ely.by закрыто. Скин не изменён.").into()
            );
        }
        // The sign-in itself happens on account.ely.by and then returns to the site.
        let Ok(url) = window.url() else { continue };
        if url.host_str() != Some("ely.by") {
            continue;
        }
        let cookies = cookies(&window)?;
        if cookies == checked {
            continue;
        }
        let Ok(user) = elyby::site_user(&cookies).await else {
            continue;
        };
        checked.clone_from(&cookies);
        if let Some(user) = user {
            if !same_account(&user, nickname) {
                return Err(error(format!(
                    "Вы вошли на сайт как {}, а в лаунчере выбран {nickname}. Войдите в тот же аккаунт, чтобы сменить скин.",
                    user.nickname
                ))
                .into());
            }
            window.close()?;
            return Ok(cookies);
        }
    }
    window.close()?;
    Err(error("Вход в Ely.by не завершён за 10 минут. Скин не изменён.").into())
}
