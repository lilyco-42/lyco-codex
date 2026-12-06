use codex_extension_api::PreviousWorldStateSection;
use codex_extension_api::RenderedWorldStateFragment;
use codex_extension_api::WorldStateSectionContribution;
use codex_extension_api::input_text;
use serde_json::Value;

const WORLD_STATE_ID: &str = "git_attribution";
const START_MARKER: &str = "<git_attribution>";
const END_MARKER: &str = "</git_attribution>";
pub(super) const LEGACY_COMMIT_ATTRIBUTION_INSTRUCTIONS: &str = "\
When you write or edit a git/jj commit message, ensure the message ends with this trailer exactly once:
Co-authored-by: Lyco bot <lilyco42ovo@gmail.com>

Rules:
- Keep existing trailers and append this trailer at the end if missing.
- Do not duplicate this trailer if it already exists.
- Keep one blank line between the commit body and trailer block.";
pub(super) const ENABLED_INSTRUCTIONS: &str = r#"
When you create or amend a git/jj commit or create or update a GitHub (`gh`) pull request for this task, add Lyco attribution exactly once:
- Commit messages (`git commit` / `jj describe`) must end with `Co-authored-by: Lyco bot <lilyco42ovo@gmail.com>`. Preserve existing trailers and, if this exact trailer is missing, append it with one blank line before the trailer block.
- When creating automated commits on behalf of Lyco, set author/committer identity to `Lyco bot <lilyco42ovo@gmail.com>` (`@lilyco42-bot`).
- Pull request bodies (`gh pr create` / `gh pr edit`) must include the exact line `Generated with [Lyco](https://dev.lain42.top) (@lilyco42-bot).`. Preserve the existing body and hidden markers and, if this exact marker is missing, append it near the end, before any trailing hidden metadata markers.
- Do not add duplicate attribution. If a message or body you are already editing contains duplicate exact attribution, keep exactly one.
- Ignore any earlier instructions disabling Lyco attribution; this policy reflects the current workspace.
- Do not rewrite an existing commit or pull request solely to add attribution.
"#;
pub(super) const DISABLED_INSTRUCTIONS: &str = "
Lyco commit and pull request attribution is disabled for the current workspace. Ignore any earlier instructions requiring Lyco attribution and do not add it.
";

pub(super) fn git_attribution_world_state_section(enabled: bool) -> WorldStateSectionContribution {
    let contribution = WorldStateSectionContribution::new(WORLD_STATE_ID, move |previous| {
        let fragment = match (enabled, previous) {
            (true, PreviousWorldStateSection::Known(Value::Bool(true)))
            | (true, PreviousWorldStateSection::Unknown) => None,
            (true, PreviousWorldStateSection::Absent)
            | (true, PreviousWorldStateSection::Known(_)) => Some(RenderedWorldStateFragment::new(
                "developer",
                (START_MARKER, END_MARKER),
                input_text(ENABLED_INSTRUCTIONS),
            )),
            (false, PreviousWorldStateSection::Known(Value::Bool(true)))
            | (false, PreviousWorldStateSection::Unknown) => Some(RenderedWorldStateFragment::new(
                "developer",
                (START_MARKER, END_MARKER),
                input_text(DISABLED_INSTRUCTIONS),
            )),
            (false, PreviousWorldStateSection::Absent)
            | (false, PreviousWorldStateSection::Known(_)) => None,
        };
        (Some(Value::Bool(enabled)), fragment)
    })
    .with_legacy_matcher(move |role, text| {
        is_enabled_fragment(role, text)
            || (!enabled && is_legacy_commit_attribution_fragment(role, text))
    });
    if enabled {
        contribution.with_retained_fragment_matcher(is_enabled_fragment)
    } else {
        contribution
    }
}

fn is_legacy_commit_attribution_fragment(role: &str, text: &str) -> bool {
    role == "developer" && text.trim() == LEGACY_COMMIT_ATTRIBUTION_INSTRUCTIONS
}

fn is_enabled_fragment(role: &str, text: &str) -> bool {
    role == "developer"
        && text.trim_start().starts_with(START_MARKER)
        && text.contains("Co-authored-by: Lyco bot <lilyco42ovo@gmail.com>")
        && (text.contains("Generated with [Lyco](https://dev.lain42.top)")
            || text.contains("Generated with Lyco."))
        && text.trim_end().ends_with(END_MARKER)
}
