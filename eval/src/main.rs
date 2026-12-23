//! `cargo run -p tsuzuki-eval --release -- --help`

use std::path::PathBuf;
use std::time::Duration;
use tsuzuki_eval::dataset::{load_language, CATEGORIES};
use tsuzuki_eval::report::{summarize, table};
use tsuzuki_eval::run::{CaseResult, EvaluationSession, RunConfig};
use tsuzuki_eval::{default_data_dir, language_from_key};

const HELP: &str = "\
Runs the prediction pipeline on the data in eval/data against a real model and scores the
candidates. It sends the texts of the data set to the service you name and may cost money. The
results (candidates included) are saved as JSON under eval/results, which git ignores.

usage: tsuzuki-eval [options]
  --lang <keys>       languages, comma separated (en,ja,zh-Hans,zh-Hant,ko,es,fr,de); default all
  --category <names>  only these categories, comma separated
  --limit <n>         at most n cases per language
  --service <id>      chatgpt, openai, gemini, claude, openrouter, ollama
  --provider <name>   openai (default), anthropic or chatgpt (env TSUZUKI_PROVIDER)
  --saved-auth       use saved Tsuzuki credentials (macOS/Windows; ChatGPT requires it)
  --model <name>      the model                            (env OPENAI_MODEL / ANTHROPIC_MODEL)
  --base-url <url>    the service address                  (env OPENAI_BASE_URL / ANTHROPIC_BASE_URL)
  --timeout <secs>    wait per case, default 60
  --out <file>        where to save the results as JSON
  --data <dir>        the data folder, default eval/data
  --system-prompt <file>  replace the system prompt for this evaluation only
  --list              only list the cases and exit

The API key is read from TSUZUKI_EVAL_API_KEY, or else OPENAI_API_KEY / ANTHROPIC_API_KEY. A
local server on http://localhost needs none. With --saved-auth no API key environment variable is
used. Quit Tsuzuki before evaluating with the saved ChatGPT sign-in; token rotation is shared.";

struct Options {
    languages: Vec<String>,
    categories: Vec<String>,
    limit: Option<usize>,
    provider: Option<String>,
    service: Option<String>,
    saved_auth: bool,
    model: Option<String>,
    base_url: Option<String>,
    system_prompt: Option<PathBuf>,
    timeout: u64,
    out: Option<PathBuf>,
    data: PathBuf,
    list: bool,
}

fn parse_args(args: Vec<String>) -> Result<Options, String> {
    let mut options = Options {
        languages: Vec::new(),
        categories: Vec::new(),
        limit: None,
        provider: None,
        service: None,
        saved_auth: false,
        model: None,
        base_url: None,
        system_prompt: None,
        timeout: 60,
        out: None,
        data: default_data_dir(),
        list: false,
    };
    let mut args = args.into_iter();
    let split = |text: String| -> Vec<String> {
        text.split(',')
            .map(|part| part.trim().to_owned())
            .filter(|part| !part.is_empty())
            .collect()
    };
    while let Some(flag) = args.next() {
        if flag == "--list" {
            options.list = true;
            continue;
        }
        if flag == "--saved-auth" {
            options.saved_auth = true;
            continue;
        }
        let mut value = || args.next().ok_or_else(|| format!("{flag} needs a value"));
        match flag.as_str() {
            "--lang" => options.languages = split(value()?),
            "--category" => options.categories = split(value()?),
            "--limit" => options.limit = Some(value()?.parse().map_err(|_| "--limit is a number")?),
            "--provider" => options.provider = Some(value()?),
            "--service" => options.service = Some(value()?),
            "--model" => options.model = Some(value()?),
            "--base-url" => options.base_url = Some(value()?),
            "--timeout" => {
                options.timeout = value()?.parse().map_err(|_| "--timeout is a number")?
            }
            "--out" => options.out = Some(PathBuf::from(value()?)),
            "--data" => options.data = PathBuf::from(value()?),
            "--system-prompt" => options.system_prompt = Some(PathBuf::from(value()?)),
            other => return Err(format!("unknown option {other}")),
        }
    }
    Ok(options)
}

fn env(name: &str) -> Option<String> {
    tsuzuki_core::process_env(name)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("{HELP}");
        return;
    }
    if let Err(message) = run(args) {
        eprintln!("error: {message}");
        std::process::exit(1);
    }
}

fn run(args: Vec<String>) -> Result<(), String> {
    let options = parse_args(args)?;
    let languages: Vec<_> = if options.languages.is_empty() {
        tsuzuki_core::Language::ALL.to_vec()
    } else {
        options
            .languages
            .iter()
            .map(|key| language_from_key(key).ok_or_else(|| format!("unknown language {key}")))
            .collect::<Result<_, _>>()?
    };
    if let Some(unknown) = options
        .categories
        .iter()
        .find(|category| !CATEGORIES.contains(&category.as_str()))
    {
        return Err(format!("unknown category {unknown}"));
    }

    let mut work = Vec::new();
    for language in languages {
        let cases = load_language(&options.data, language)?;
        let chosen = cases
            .into_iter()
            .filter(|case| {
                options.categories.is_empty() || options.categories.contains(&case.category)
            })
            .take(options.limit.unwrap_or(usize::MAX));
        work.extend(chosen.map(|case| (language, case)));
    }
    if options.list {
        for (language, case) in &work {
            println!("{}\t{}\t{}", language.key(), case.category, case.id);
        }
        return Ok(());
    }
    if work.is_empty() {
        return Err("no cases chosen".into());
    }

    let service = options
        .service
        .as_deref()
        .map(|id| {
            let id = if id == "claude" { "anthropic" } else { id };
            tsuzuki_core::service_presets()
                .iter()
                .find(|preset| preset.id == id)
                .ok_or_else(|| format!("unknown service {id}"))
        })
        .transpose()?;
    if service.is_some() && (options.provider.is_some() || options.base_url.is_some()) {
        return Err("--service cannot be combined with --provider or --base-url.".into());
    }
    let saved = options.saved_auth;
    let provider = service
        .map(|preset| preset.provider.name().to_owned())
        .or(options.provider)
        .or_else(|| if saved { None } else { env("TSUZUKI_PROVIDER") })
        .unwrap_or_else(|| "openai".into());
    let (model_env, url_env, default_key_env) = match provider.as_str() {
        "openai" => ("OPENAI_MODEL", "OPENAI_BASE_URL", "OPENAI_API_KEY"),
        "anthropic" => ("ANTHROPIC_MODEL", "ANTHROPIC_BASE_URL", "ANTHROPIC_API_KEY"),
        "chatgpt" => ("", "", ""),
        other => return Err(format!("unknown provider {other}")),
    };
    let key_env = match service.map(|preset| preset.id) {
        Some("gemini") => "GEMINI_API_KEY",
        Some("openrouter") => "OPENROUTER_API_KEY",
        Some("ollama" | "chatgpt") => "",
        _ => default_key_env,
    };
    let preferred =
        service.and_then(|preset| preset.models.first().map(|model| (*model).to_owned()));
    let service_url = service
        .filter(|preset| preset.provider != tsuzuki_core::Provider::ChatGpt)
        .map(|preset| preset.base_url.to_owned());
    let config = RunConfig {
        provider,
        model: options
            .model
            .or(preferred)
            .or_else(|| if saved { None } else { env(model_env) }),
        base_url: if service.is_some() {
            service_url
        } else {
            options
                .base_url
                .or_else(|| if saved { None } else { env(url_env) })
        },
        api_key: if saved {
            None
        } else {
            env("TSUZUKI_EVAL_API_KEY").or_else(|| env(key_env))
        },
        system_prompt: options
            .system_prompt
            .map(|path| {
                let prompt = std::fs::read_to_string(&path)
                    .map_err(|error| format!("{}: {error}", path.display()))?;
                if prompt.trim().is_empty() {
                    return Err("The system prompt must not be empty.".to_owned());
                }
                Ok(prompt.replace("\r\n", "\n"))
            })
            .transpose()?,
        saved_auth: saved,
        timeout: Duration::from_secs(options.timeout),
    };
    let mut session = EvaluationSession::new(&config)?;

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    eprintln!(
        "{} cases, {} {}",
        work.len(),
        config.provider,
        config.model.as_deref().unwrap_or("(default model)")
    );
    let mut results: Vec<CaseResult> = Vec::new();
    let mut stopped = false;
    for (index, (language, case)) in work.iter().enumerate() {
        let result = session.run_case(&runtime, *language, case)?;
        eprintln!(
            "[{}/{}] {:<18} {:>6}ms {}",
            index + 1,
            work.len(),
            result.id,
            result.millis,
            match (&result.candidate, result.notices.first()) {
                (Some(candidate), _) => candidate.replace('\n', " "),
                (None, Some(notice)) => format!("({notice})"),
                (None, None) => "(no answer)".into(),
            }
        );
        let key_missing = result
            .notices
            .iter()
            .any(|notice| notice == "ApiKeyMissing");
        let sign_in_failed = config.provider == "chatgpt"
            && result.notices.iter().any(|notice| {
                matches!(
                    notice.as_str(),
                    "SignInRequired"
                        | "RequestFailed"
                        | "UsageLimitReached"
                        | "Timeout"
                        | "RequestTimedOut"
                )
            });
        results.push(result);
        if sign_in_failed {
            eprintln!("ChatGPT evaluation stopped after an authentication, request or usage-limit error; check the saved sign-in before retrying.");
            stopped = true;
            break;
        }
        if key_missing {
            return Err(format!(
                "no API key: set TSUZUKI_EVAL_API_KEY or {key_env}, or use a local address"
            ));
        }
    }

    let summaries = summarize(&results);
    println!("\n{}", table(&summaries));
    let out = options.out.unwrap_or_else(|| {
        let seconds = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |time| time.as_secs());
        default_data_dir()
            .with_file_name("results")
            .join(format!("run-{seconds}.json"))
    });
    let report = serde_json::json!({
        "provider": config.provider,
        "model": config.model,
        "base_url": config.base_url,
        "auth": if config.saved_auth { "saved" } else { "environment" },
        "system_prompt": config.system_prompt.clone().unwrap_or_else(tsuzuki_core::default_system_prompt),
        "planned_cases": work.len(),
        "complete": !stopped,
        "summaries": summaries,
        "results": results,
    });
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    std::fs::write(
        &out,
        serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?,
    )
    .map_err(|error| format!("{}: {error}", out.display()))?;
    eprintln!("saved {}", out.display());
    if stopped {
        return Err("ChatGPT evaluation incomplete; partial results saved.".into());
    }
    Ok(())
}
