//! `cargo run -p tsuzuki-eval --release -- --help`

use std::path::PathBuf;
use std::time::Duration;
use tsuzuki_eval::dataset::{load_language, CATEGORIES};
use tsuzuki_eval::report::{summarize, table};
use tsuzuki_eval::run::{run_case, CaseResult, RunConfig};
use tsuzuki_eval::{default_data_dir, language_from_key};

const HELP: &str = "\
Runs the prediction pipeline on the data in eval/data against a real model and scores the
candidates. It sends the texts of the data set to the service you name and may cost money. The
results (candidates included) are saved as JSON under eval/results, which git ignores.

usage: tsuzuki-eval [options]
  --lang <keys>       languages, comma separated (en,ja,zh-Hans,zh-Hant,ko,es,fr,de); default all
  --category <names>  only these categories, comma separated
  --limit <n>         at most n cases per language
  --provider <name>   openai (default) or anthropic        (env TSUZUKI_PROVIDER)
  --model <name>      the model                            (env OPENAI_MODEL / ANTHROPIC_MODEL)
  --base-url <url>    the service address                  (env OPENAI_BASE_URL / ANTHROPIC_BASE_URL)
  --timeout <secs>    wait per case, default 60
  --out <file>        where to save the results as JSON
  --data <dir>        the data folder, default eval/data
  --list              only list the cases and exit

The API key is read from TSUZUKI_EVAL_API_KEY, or else OPENAI_API_KEY / ANTHROPIC_API_KEY. A
local server on http://localhost needs none.";

struct Options {
    languages: Vec<String>,
    categories: Vec<String>,
    limit: Option<usize>,
    provider: Option<String>,
    model: Option<String>,
    base_url: Option<String>,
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
        model: None,
        base_url: None,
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
        let mut value = || args.next().ok_or_else(|| format!("{flag} needs a value"));
        match flag.as_str() {
            "--lang" => options.languages = split(value()?),
            "--category" => options.categories = split(value()?),
            "--limit" => options.limit = Some(value()?.parse().map_err(|_| "--limit is a number")?),
            "--provider" => options.provider = Some(value()?),
            "--model" => options.model = Some(value()?),
            "--base-url" => options.base_url = Some(value()?),
            "--timeout" => {
                options.timeout = value()?.parse().map_err(|_| "--timeout is a number")?
            }
            "--out" => options.out = Some(PathBuf::from(value()?)),
            "--data" => options.data = PathBuf::from(value()?),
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

    let provider = options
        .provider
        .clone()
        .or_else(|| env("TSUZUKI_PROVIDER"))
        .unwrap_or_else(|| "openai".into());
    let (model_env, url_env, key_env) = match provider.as_str() {
        "openai" => ("OPENAI_MODEL", "OPENAI_BASE_URL", "OPENAI_API_KEY"),
        "anthropic" => ("ANTHROPIC_MODEL", "ANTHROPIC_BASE_URL", "ANTHROPIC_API_KEY"),
        other => return Err(format!("unknown provider {other}")),
    };
    let config = RunConfig {
        provider,
        model: options.model.clone().or_else(|| env(model_env)),
        base_url: options.base_url.clone().or_else(|| env(url_env)),
        api_key: env("TSUZUKI_EVAL_API_KEY").or_else(|| env(key_env)),
        timeout: Duration::from_secs(options.timeout),
    };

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
    for (index, (language, case)) in work.iter().enumerate() {
        let result = run_case(&runtime, &config, *language, case)?;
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
        results.push(result);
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
    Ok(())
}
