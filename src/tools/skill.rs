//! Skill Tool

use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::core::tool::{Progress, Tool};

/// A skill takes no input: it gives the same instructions
/// each time.
#[derive(
    Serialize, Deserialize, JsonSchema, Clone, Debug,
)]
#[serde(deny_unknown_fields)]
pub struct SkillToolInput {}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SkillToolOutput {
    /// The skill's instructions: its file, after the
    /// frontmatter.
    pub instructions: String,
}

/// What a config writes to set up a skill.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SkillToolSettings {
    /// The skill's file, relative to where holliday is
    /// run. It starts with frontmatter: a `---` line, YAML
    /// whose `description` says what the skill is for, and
    /// another `---` line. The instructions come after it.
    /// A SKILL.md of the Agent Skills format is such a
    /// file.
    skill_path: PathBuf,
}

/// Gives the instructions of a skill, kept in a file, to a
/// controller that runs it once the skill's description
/// says it applies. The file is read once, as the config
/// is: a file that is missing, or that does not say
/// what the skill is for or what to do, is refused then.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(try_from = "SkillToolSettings")]
pub struct SkillTool {
    description:  String,
    instructions: String,
}

impl SkillTool {
    /// The skill in the file at `path`.
    pub fn load(
        path: impl AsRef<Path>
    ) -> Result<SkillTool, String> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("the skill {} could not be read: {error}", path.display()))?;
        parse(&text).map_err(|error| {
            format!(
                "the skill {} cannot be used: {error}",
                path.display()
            )
        })
    }
}

impl TryFrom<SkillToolSettings> for SkillTool {
    type Error = String;

    fn try_from(
        settings: SkillToolSettings
    ) -> Result<SkillTool, String> {
        SkillTool::load(settings.skill_path)
    }
}

impl Tool for SkillTool {
    type Input = SkillToolInput;
    type Output = SkillToolOutput;
    type Progress = ();

    const KIND: &'static str = "skill";

    fn description(&self) -> String {
        format!(
            "{}\n\nThis is a skill: running it gives its instructions, which you are to follow from then on, \
             where they apply. Its `input` is empty.",
            self.description
        )
    }

    async fn execute(
        &self,
        _input: &SkillToolInput,
        _progress: &dyn Progress<()>,
    ) -> Result<SkillToolOutput, String> {
        Ok(SkillToolOutput {
            instructions: self.instructions.clone(),
        })
    }
}

/// The keys of a skill's frontmatter that are read. The
/// others, such as the `name` of the Agent Skills format,
/// are left alone: a tool goes by the name the config sets
/// it up under.
#[derive(Deserialize)]
struct Frontmatter {
    description: String,
}

/// The skill a file's text has: what it is for, and its
/// instructions.
fn parse(text: &str) -> Result<SkillTool, String> {
    let text =
        text.strip_prefix('\u{feff}').unwrap_or(text);
    let (frontmatter, instructions) = split(text).ok_or(
        "it does not start with frontmatter: a `---` line, then the skill's `description`, then another `---` line",
    )?;
    let Frontmatter { description } = serde_yaml_ng::from_str(frontmatter)
        .map_err(|error| format!("its frontmatter is not YAML with a `description`: {error}"))?;

    let (description, instructions) =
        (description.trim(), instructions.trim());
    if description.is_empty() {
        return Err(String::from(
            "its `description` is empty, but controllers decide from it when to run the skill",
        ));
    }
    if instructions.is_empty() {
        return Err(String::from(
            "it has no instructions after its frontmatter",
        ));
    }
    Ok(SkillTool {
        description:  description.to_string(),
        instructions: instructions.to_string(),
    })
}

/// The frontmatter of the text and what comes after it, if
/// the text starts with a `---` line and has another one
/// after that.
fn split(text: &str) -> Option<(&str, &str)> {
    let mut lines = text.split_inclusive('\n');
    let opening = lines.next()?;
    if opening.trim_end() != "---" {
        return None;
    }
    let mut end = opening.len();
    for line in lines {
        if line.trim_end() == "---" {
            return Some((
                &text[opening.len()..end],
                &text[end + line.len()..],
            ));
        }
        end += line.len();
    }
    None
}
