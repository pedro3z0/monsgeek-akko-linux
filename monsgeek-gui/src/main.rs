//! MonsGeek/Akko GTK4 GUI
//!
//! Main application entry point.

mod model;
mod service;
mod ui;

use std::sync::mpsc;

use futures::channel::mpsc as futures_mpsc;
use futures::StreamExt;

use gtk4::prelude::*;
use gtk4::Application;
use tracing::info;

use crate::model::AppState;
use crate::service::{Request, Response};
use crate::ui::layout::MonsGeekApp;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_target(true)
        .init();

    info!("Starting MonsGeek/Akko GUI");

    let app = Application::builder()
        .application_id("com.monsgeek.akko.gui")
        .build();

    app.connect_activate(move |app| {
        let state = AppState::default();
        let (req_tx, req_rx) = mpsc::channel::<Request>();
        let (resp_tx, resp_rx) = futures_mpsc::channel::<Response>(16);

        // Spawn the background device service.
        let _device_service = crate::service::device::DeviceService::spawn(
            req_rx, resp_tx,
        );

        let window = gtk4::ApplicationWindow::builder()
            .application(app)
            .title("MonsGeek/Akko GUI")
            .default_width(1400)
            .default_height(900)
            .build();

        let mut ui_app = MonsGeekApp::new(state, req_tx);
        window.set_child(Some(ui_app.root_widget()));
        window.show();

        // Spawn a background task to process service responses.
        glib::MainContext::default().spawn_local(async move {
            let mut resp_rx = resp_rx;
            while let Some(resp) = resp_rx.next().await {
                tracing::debug!("Service response: {:?}", resp);
                ui_app.apply_response(resp);
            }
        });
    });

    app.run();
}
