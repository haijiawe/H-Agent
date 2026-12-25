//! Loading, selecting and listing the cards of a suite.

use super::*;

#[cfg(test)]
pub(super) fn cards() -> Result<Vec<TaskCard>, String> {
    cards_for(&GENERAL)
}

pub(super) fn cards_for(suite: &Suite) -> Result<Vec<TaskCard>, String> {
    if let Some(dir) = suite.card_dir() {
        return cards_from_dir_for(suite, &dir);
    }
    cards_from_texts(
        suite
            .embedded
            .iter()
            .map(|text| (*text).to_string())
            .collect(),
    )
}

#[cfg(test)]
pub(super) fn cards_from_dir(dir: &Path) -> Result<Vec<TaskCard>, String> {
    cards_from_dir_for(&GENERAL, dir)
}

pub(super) fn cards_from_dir_for(suite: &Suite, dir: &Path) -> Result<Vec<TaskCard>, String> {
    let mut texts = Vec::new();
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|err| format!("read {}: {err}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("json"))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .map(|name| name != "baseline.json")
                .unwrap_or(false)
        })
        .collect();
    entries.sort();
    for path in entries {
        let text =
            fs::read_to_string(&path).map_err(|err| format!("read {}: {err}", path.display()))?;
        texts.push((path.display().to_string(), text));
    }
    if texts.is_empty() {
        return Err(format!("no {} cards in {}", suite.name, dir.display()));
    }
    cards_from_named_texts(texts)
}

pub(super) fn cards_from_texts(texts: Vec<String>) -> Result<Vec<TaskCard>, String> {
    cards_from_named_texts(
        texts
            .into_iter()
            .enumerate()
            .map(|(index, text)| (format!("card {}", index + 1), text))
            .collect(),
    )
}

pub(super) fn cards_from_named_texts(
    texts: Vec<(String, String)>,
) -> Result<Vec<TaskCard>, String> {
    let mut cards = Vec::with_capacity(texts.len());
    let mut ids = BTreeMap::new();
    for (index, (name, text)) in texts.iter().enumerate() {
        let card: TaskCard =
            serde_json::from_str(text).map_err(|err| format!("{name} does not parse: {err}"))?;
        if card.id.trim().is_empty() {
            return Err(format!("{name} has an empty id"));
        }
        if ids.insert(card.id.clone(), index).is_some() {
            return Err(format!("card id {:?} is used twice", card.id));
        }
        if card.prompt.is_none() && card.prompts.is_empty() {
            return Err(format!("card {} has no prompt", card.id));
        }
        if card.checks.is_empty() {
            return Err(format!("card {} has no checks", card.id));
        }
        cards.push(card);
    }
    Ok(cards)
}

pub(super) fn select(
    cards: Vec<TaskCard>,
    task: Option<&str>,
    suite: &Suite,
    stderr: &mut dyn Write,
) -> Result<Vec<TaskCard>, i32> {
    let Some(name) = task else {
        return Ok(cards);
    };
    let wanted = name.trim().to_ascii_uppercase();
    if !cards.iter().any(|card| card.id == wanted) {
        let known = cards
            .iter()
            .map(|card| card.id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(
            stderr,
            "h-agent eval: unknown {} task {:?}; known: {known}",
            suite.name,
            one_line(name)
        );
        return Err(EXIT_USAGE);
    }
    Ok(cards.into_iter().filter(|card| card.id == wanted).collect())
}

/// Load the suite's cards, handle `--list`, and apply `--task`. `Err(code)` is
/// the exit code to return; a successful `--list` returns `Err(EXIT_OK)`.
pub(super) fn prepare_for_run(
    suite: &Suite,
    json: bool,
    list: bool,
    task: Option<&str>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<Vec<TaskCard>, i32> {
    let cards = match cards_for(suite) {
        Ok(cards) => cards,
        Err(message) => {
            let _ = writeln!(stderr, "h-agent eval: {} cards: {message}", suite.name);
            return Err(EXIT_FAILURE);
        }
    };
    if list {
        if task.is_some() {
            let _ = writeln!(
                stderr,
                "h-agent eval: --{} --list cannot be combined with --task",
                suite.flag
            );
            return Err(EXIT_USAGE);
        }
        return Err(render_list(&cards, suite, json, stdout, stderr));
    }
    select(cards, task, suite, stderr)
}

pub(super) fn render_list(
    cards: &[TaskCard],
    suite: &Suite,
    json: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let tasks = cards
        .iter()
        .map(|card| ListEntry {
            id: card.id.clone(),
            title: card.title.clone(),
            kind: card.kind.clone(),
            summary: card.summary.clone(),
            prompt_turns: if card.prompts.is_empty() {
                usize::from(card.prompt.is_some())
            } else {
                card.prompts.len()
            },
            allowed_tools: card.allowed_tools.clone(),
            requires: card.requires.clone(),
            steps: card.budget.steps,
            tool_calls: card.budget.tool_calls,
        })
        .collect();
    if json {
        let doc = ListReport {
            mode: suite.list_mode,
            agent_ran: false,
            tasks,
        };
        crate::write_json(stdout, stderr, "eval", &doc)
    } else {
        for task in &tasks {
            let _ = writeln!(
                stdout,
                "{:<4} {:<11} turns={} steps={} tools={}  {}",
                task.id, task.kind, task.prompt_turns, task.steps, task.tool_calls, task.title
            );
            let _ = writeln!(
                stdout,
                "     requires: {}",
                if task.requires.is_empty() {
                    "none".to_string()
                } else {
                    task.requires.join(", ")
                }
            );
        }
        EXIT_OK
    }
}
