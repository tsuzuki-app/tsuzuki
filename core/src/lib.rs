//! Tsuzuki core: settings, the sensitive-data filter, prediction requests and responses.

mod chatgpt;
mod debug_log;
mod engine;
mod host;
mod http;
mod image_support;
mod imaging;
mod lang;
mod oauth;
mod presets;
mod privacy;
mod provider;
mod request;
mod response;
mod settings;
pub mod settings_page;
pub mod sites;
pub mod status;
mod text;

pub use chatgpt::CREDENTIALS_KEY as CHATGPT_CREDENTIALS_KEY;
pub use engine::{
    BoxFuture, Engine, LoginHandle, SettingsPatch, SignInSession, Transport, TsuzukiError,
    CONTENT_LOG_TARGET,
};
pub use host::{
    ActivityKind, Anchor, HostError, InputSnapshot, InsertResult, Insertion, Notice, OcrLine,
    OcrWord, PlatformHost, PreflightCapture, Rect, TextDirection, WindowImage,
};
pub use http::{
    check_transport, is_unencrypted_network, HttpClient, Interruption, ModelChoice, ModelsRequest,
    PredictionOutcome, PredictionRequest, SendError,
};
pub use lang::Language;
pub use oauth::login_service_ids;
pub use presets::{service_presets, ServicePreset};
pub use provider::{api_endpoint, models_endpoint, Provider};
pub use request::{default_system_prompt, memory_limit_utf16};
pub use settings::{process_env, AppPaths, ConfigFile, Endpoint, Options, Settings};
pub use text::{
    estimate_suggestion_budget, has_editor_text, inline_space, suggestion_budget_sample,
};
