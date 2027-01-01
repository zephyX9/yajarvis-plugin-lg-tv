//! Приглушение телевизора на время разговора с ассистентом.
use crate::tv::Tv;
use crate::{Core, store};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;

#[derive(Debug, PartialEq)]
pub enum Event { Start, Activity, End }

impl Event {
    pub fn parse(kind: &str) -> Option<Event> {
        match kind {
            "dialog.listening" => Some(Event::Start),
            "dialog.thinking" | "dialog.speaking_start" | "dialog.speaking_end" => Some(Event::Activity),
            "dialog.ended" => Some(Event::End),
            _ => None,
        }
    }
}

/// Пауза после конца разговора: вдруг сразу начнётся следующий.
const SETTLE: Duration = Duration::from_secs(1);
/// Страховка, если конец разговора так и не пришёл.
const LOST: Duration = Duration::from_secs(180);

pub async fn worker(core: Arc<Core>, mut queue: UnboundedReceiver<Event>) {
    let mut restore_in: Option<Duration> = None;
    loop {
        let next = match restore_in {
            Some(wait) => match tokio::time::timeout(wait, queue.recv()).await {
                Ok(next) => next,
                Err(_) => {
                    core.restore().await;
                    restore_in = None;
                    continue;
                }
            },
            None => queue.recv().await,
        };
        match next {
            Some(Event::Start) => {
                core.duck().await;
                restore_in = Some(LOST);
            }
            Some(Event::Activity) => restore_in = restore_in.map(|_| LOST),
            Some(Event::End) => restore_in = Some(SETTLE),
            None => break,
        }
    }
}

impl Core {
    pub fn ducked(&self) -> Option<(i64, i64)> {
        self.saved.read().unwrap().duck
    }

    fn remember(&self, duck: Option<(i64, i64)>) {
        let mut saved = self.saved.write().unwrap();
        if saved.duck != duck {
            saved.duck = duck;
            store(&saved);
        }
    }

    /// Новая громкость «после разговора».
    pub fn retarget(&self, change: impl Fn(i64) -> i64) -> i64 {
        let Some((old, set)) = self.ducked() else { return 0 };
        let new = change(old).clamp(0, 100);
        self.remember(Some((new, set)));
        new
    }

    /// Громкость для ответа человеку: во время приглушения называем обычную.
    pub async fn heard(&self, tv: &mut Tv) -> Result<(i64, bool), String> {
        let (now, muted) = Core::volume(tv).await?;
        Ok(match self.ducked() {
            Some((old, set)) if set == now => (old, muted),
            _ => (now, muted),
        })
    }

    /// Выключенный телевизор не будим и ошибок вслух не говорим.
    async fn duck(&self) {
        let step = self.config().duck;
        if step == 0 || self.saved.read().unwrap().creds.key.is_none() { return; }
        let mut slot = self.conn.lock().await;
        if !matches!(self.probe(&mut slot).await, Ok(state) if !Core::standby(&state)) { return; }
        let Ok(tv) = self.link(&mut slot).await else { return };
        let result = async {
            let (now, muted) = Core::volume(tv).await?;
            // уже приглушено (повторное «слушаю» в том же разговоре)
            if self.ducked().is_some_and(|(_, set)| set == now) { return Ok(()); }
            // -1: звук на внешней акустике, число недоступно
            if muted || now <= 0 {
                self.remember(None);
                return Ok(());
            }
            let low = (now - step).max(0);
            // сначала запоминаем: если ответ потеряется, громкость всё равно вернётся
            self.remember(Some((now, low)));
            tv.request("audio/setVolume", json!({"volume": low})).await.map(|_| ())
        }
        .await;
        if let Err(e) = result {
            eprintln!("lg-tv: приглушение: {e}");
            *slot = None;
        }
    }

    pub async fn unduck(&self, tv: &mut Tv) {
        let Some((old, set)) = self.ducked() else { return };
        let result = async {
            // громкость поменяли пультом — оставляем как есть
            if Core::volume(tv).await?.0 == set {
                tv.request("audio/setVolume", json!({"volume": old})).await?;
            }
            Ok::<_, String>(())
        }
        .await;
        match result {
            Ok(()) => self.remember(None),
            Err(e) => eprintln!("lg-tv: возврат громкости: {e}"),
        }
    }

    /// Неудача не забывается: повторим после следующего разговора.
    async fn restore(&self) {
        if self.ducked().is_none() { return; }
        let mut slot = self.conn.lock().await;
        if self.probe(&mut slot).await.is_err() { return; }
        if let Ok(tv) = self.link(&mut slot).await {
            self.unduck(tv).await;
        }
    }
}
