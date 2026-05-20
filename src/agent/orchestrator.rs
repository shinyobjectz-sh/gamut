//! The agent loop.
//!
//! `run_turn` is the heart of `gamut agent`: it appends the user's
//! prompt to a session, calls Gemini with the tool declarations,
//! dispatches whichever functionCall parts come back, appends the
//! responses, and re-asks until the model returns plain text (or we
//! blow a budget / step cap).
//!
//! The orchestrator is synchronous on purpose — Gemini calls go
//! through the existing `ureq` client (see `edit/gemini.rs`), tool
//! dispatch is blocking subprocesses or local IO. The async surface
//! lives in `server.rs`, which calls `run_turn` from a `spawn_blocking`
//! task.

use serde_json::{json, Value};

use super::events::Event;
use super::session::{Session, ToolCallEntry};
use super::{AgentConfig, AgentError, AgentResult, ToolRegistry};
use crate::edit::gemini;
use std::time::Instant;

/// Outcome of one orchestrator turn.
#[derive(Debug, Clone)]
pub enum TurnOutcome {
    /// Model returned a final text reply.
    Done,
    /// Loop ran out of steps without a final reply.
    StepsExhausted,
    /// Budget exhausted before the loop finished.
    BudgetExhausted,
}

/// Default system prompt — short pointer to the gamut surface plus a
/// pointer to the gamut-director skill for richer guidance. Never
/// inline the SKILL.md (it's 1450 lines).
pub const DEFAULT_SYSTEM_PROMPT: &str = "\
You are `gamut agent`, a Rust-native motion-graphics + video agent.
Your tools are the full `gamut` CLI surface (rendering, shot edit,
txt2vid/img2vid, music gen, dialogue TTS, storyboard, continuity,
captions, query, c2pa) plus filesystem (`fs.*`) and web (`web.*`)
helpers. Always prefer one tool call over many small ones.

When the user asks for a video / commercial / spot, follow the
director playbook documented at \
`vendor/workbooks/skills/gamut-director/SKILL.md` — read it via \
`fs.read` if you need refreshers. Keep budgets tight; pass \
`dry_run: true` first when in doubt about cost.

Output paths default to the current working directory unless the user \
gives one. Return paths verbatim in your final reply.
";

/// Run a single agent turn end-to-end. Mutates `session` in place,
/// emits events via `emit`, and returns an `AgentResult` summarizing
/// the outcome.
pub fn run_turn(
    session: &mut Session,
    prompt: &str,
    tools: &ToolRegistry,
    config: &AgentConfig,
    emit: &dyn Fn(Event),
) -> Result<AgentResult, AgentError> {
    let started = Instant::now();
    let api_key = gemini::api_key_from_env().map_err(|_| AgentError::NoKey)?;

    if session.system_instruction.is_none() {
        let sys = config
            .system_prompt
            .clone()
            .unwrap_or_else(|| DEFAULT_SYSTEM_PROMPT.to_string());
        session.set_system(sys);
    }

    session.push_user(prompt);

    let declarations = tools.function_declarations();
    let mut note: Option<String> = None;
    let mut outcome = TurnOutcome::StepsExhausted;
    let mut final_text: Option<String> = None;

    for step in 0..config.max_steps {
        if session.cost_usd > config.max_cost_usd {
            note = Some(format!(
                "budget exhausted at ${:.4} (cap ${:.4})",
                session.cost_usd, config.max_cost_usd
            ));
            outcome = TurnOutcome::BudgetExhausted;
            break;
        }

        emit(Event::thinking("planning", step, session.cost_usd));

        let contents_json = Value::Array(session.contents.clone());
        let resp = gemini::generate_with_tools(
            &config.model,
            &contents_json,
            Some(&declarations),
            session.system_instruction.as_deref(),
            "high",
            &api_key,
        )
        .map_err(|e| AgentError::Gemini(e.to_string()))?;

        if let Some((pt, ot)) = resp.usage {
            session.record_gemini_cost(pt, ot, &config.model);
        }

        let calls: Vec<(String, Value, Option<String>)> = resp
            .function_calls()
            .into_iter()
            .map(|(n, a, sig)| (n.to_string(), a.clone(), sig.map(|s| s.to_string())))
            .collect();

        // If the model returned text, we're done.
        if calls.is_empty() {
            let text = resp.text().unwrap_or_default();
            session.push_assistant_text(&text);
            emit(Event::final_text(text.clone(), session.cost_usd));
            final_text = Some(text);
            outcome = TurnOutcome::Done;
            break;
        }

        // Record the model turn that emitted these function calls.
        session.push_assistant_function_calls(&calls);

        // Dispatch each call sequentially. Gemini's function-call API
        // tolerates batched responses appended in any order; we keep
        // them in call-order for determinism.
        for (name, args, _sig) in &calls {
            emit(Event::tool_call(
                name.clone(),
                args.clone(),
                step,
                session.cost_usd,
            ));
            let result = match tools.get(name) {
                Some(tool) => tool.dispatch(args),
                None => {
                    let detail = format!("unknown tool `{name}`");
                    emit(Event::tool_result(
                        name.clone(),
                        false,
                        detail.clone(),
                        step,
                        session.cost_usd,
                    ));
                    session.push_tool_response(name, &json!({ "error": detail.clone() }));
                    session.record_tool_call(ToolCallEntry {
                        name: name.clone(),
                        args: args.clone(),
                        summary: detail,
                        ok: false,
                        cost_usd: 0.0,
                    });
                    continue;
                }
            };
            emit(Event::tool_result(
                name.clone(),
                result.ok,
                result.summary.clone(),
                step,
                session.cost_usd + result.cost_usd,
            ));
            for f in &result.output_files {
                if !session.output_files.contains(f) {
                    session.output_files.push(f.clone());
                }
            }
            session.push_tool_response(name, &result.response);
            session.record_tool_call(ToolCallEntry {
                name: name.clone(),
                args: args.clone(),
                summary: result.summary.clone(),
                ok: result.ok,
                cost_usd: result.cost_usd,
            });
        }
    }

    if matches!(outcome, TurnOutcome::StepsExhausted) && final_text.is_none() {
        note = Some(format!("step cap reached ({})", config.max_steps));
    }

    Ok(AgentResult {
        final_text,
        output_files: session.output_files.clone(),
        cost_usd: session.cost_usd,
        wall_ms: started.elapsed().as_millis(),
        session_id: session.id.clone(),
        note,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::tools::default_registry;

    #[test]
    fn session_records_user_and_tool_turns() {
        let mut s = Session::new();
        s.push_user("hello");
        s.push_assistant_function_calls(&[(
            "fs.list".to_string(),
            json!({"path": "."}),
            None,
        )]);
        s.push_tool_response("fs.list", &json!({"entries": []}));
        assert_eq!(s.contents.len(), 3);
        assert_eq!(s.contents[0]["role"], "user");
        assert_eq!(s.contents[1]["role"], "model");
        assert_eq!(s.contents[2]["role"], "user");
        assert_eq!(
            s.contents[1]["parts"][0]["functionCall"]["name"],
            "fs.list"
        );
    }

    #[test]
    fn registry_decl_includes_all_tools() {
        let r = default_registry();
        let decl = r.function_declarations();
        let fds = decl[0]["function_declarations"].as_array().unwrap();
        let names: Vec<&str> = fds
            .iter()
            .map(|fd| fd["name"].as_str().unwrap())
            .collect();
        for expected in [
            "gamut.shot.edit",
            "gamut.shot.txt2vid",
            "gamut.shot.img2vid",
            "gamut.shot.refine_face",
            "gamut.shot.upscale",
            "gamut.image.scene_still",
            "gamut.image.hero_panels",
            "gamut.image.composite",
            "gamut.image.isolate",
            "gamut.music.gen",
            "gamut.dialogue.tts",
            "gamut.render",
            "verify",
            "workflow.run",
            "brief.check",
            "screenplay.parse",
            "velocity.propose",
            "velocity.validate",
            "storyboard.plan",
            "storyboard.verify",
            "continuity.check",
            "transitions.classify",
            "captions.align",
            "query.scene_graph",
            "query.pixels",
            "query.snapshot",
            "query.beat",
            "c2pa.sign",
            "c2pa.verify",
            "fs.read",
            "fs.write",
            "fs.list",
            "fs.exists",
            "fs.mkdir",
            "web.search",
            "web.fetch",
        ] {
            assert!(
                names.contains(&expected),
                "registry missing tool `{expected}`"
            );
        }
    }
}
