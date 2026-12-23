//! Keep the update job alive when the window is hidden in the tray.
use super::Desktop;
use crate::update;
use gpui_kit::Context;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Default, PartialEq)]
pub(super) enum UpdateState {
    #[default]
    Idle,
    Checking,
    Current,
    Available(String),
    Installing,
    Installed(String),
    Failed(String),
}

#[derive(Clone, Default)]
pub(crate) struct Updater(Arc<Mutex<(UpdateState, Option<Instant>)>>);

impl Updater {
    pub(super) fn state(&self) -> UpdateState {
        self.0.lock().unwrap().0.clone()
    }
    pub(super) fn start(&self, automatic: bool, install: Option<String>) {
        let mut job = self.0.lock().unwrap();
        if matches!(
            job.0,
            UpdateState::Checking | UpdateState::Installing | UpdateState::Installed(_)
        ) || (automatic
            && job
                .1
                .is_some_and(|at| at.elapsed() < Duration::from_secs(86400)))
        {
            return;
        }
        if let Some(v) = &install {
            if !matches!(&job.0,UpdateState::Available(latest) if latest==v) {
                return;
            }
            job.0 = UpdateState::Installing;
        } else {
            job.1 = Some(Instant::now());
            job.0 = UpdateState::Checking;
        }
        let shared = self.clone();
        let result = std::thread::Builder::new()
            .name("github-update".into())
            .spawn(move || {
                let result = run(install);
                shared.0.lock().unwrap().0 =
                    result.unwrap_or_else(|e| UpdateState::Failed(format!("{e:#}")));
            });
        if let Err(e) = result {
            job.0 = UpdateState::Failed(e.to_string());
        }
    }
}

fn run(install: Option<String>) -> anyhow::Result<UpdateState> {
    let v = update::check()?;
    if !update::newer(&v) {
        return Ok(UpdateState::Current);
    }
    if install.as_deref() == Some(v.to_string().as_str()) {
        update::install(&v)?;
        Ok(UpdateState::Installed(v.to_string()))
    } else {
        Ok(UpdateState::Available(v.to_string()))
    }
}

impl Desktop {
    pub(super) fn check_update(&mut self, cx: &mut Context<Self>) {
        self.updater.start(false, None);
        self.update = self.updater.state();
        cx.notify();
    }
    pub(super) fn install_update(&mut self, cx: &mut Context<Self>) {
        if let UpdateState::Available(v) = &self.update
            && self.manager.as_ref().is_some_and(|m| !m.sandbox)
        {
            self.updater.start(false, Some(v.clone()));
            self.update = self.updater.state();
            cx.notify();
        }
    }
}
