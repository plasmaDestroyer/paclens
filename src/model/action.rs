use super::SourceId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionPlan {
    pub steps: Vec<ActionStep>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionStep {
    pub source_id: SourceId,
    pub kind: ActionKind,
    pub targets: Vec<String>,
    /// The exact argv, without the privilege tool in front.
    pub command: Vec<String>,
    /// Not always the source id: flatpak's two installations are two steps.
    pub label: String,
    /// Declared by whoever builds the step, never read out of the source id.
    pub privileged: bool,
    /// Needs the terminal to itself, because the tool may ask questions.
    pub interactive: bool,
    /// Takes pacman's database lock (`db.lck`).
    pub pacman_db: bool,
    /// The source whose step must be over first when both run in the background:
    /// cargo builds with the toolchain rustup replaces.
    pub after: Option<SourceId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionKind {
    PreHook,
    PostHook,
    Update,
    Install,
    /// Copies user-owned profile dirs. Never privileged.
    Migrate,
    /// Removes the source side, after the user checked that the target works.
    Remove,
    Restart,
}

impl ActionStep {
    /// It takes pacman's database without root from paclens: the tool asks for root by itself.
    pub fn elevates(&self) -> bool {
        self.pacman_db && !self.privileged
    }
}

impl ActionPlan {
    pub fn requires_sudo(&self) -> bool {
        self.steps.iter().any(|s| s.privileged)
    }

    /// Not the step count: flatpak is one source with two steps.
    pub fn source_count(&self) -> usize {
        let mut ids: Vec<&SourceId> = self
            .steps
            .iter()
            .filter(|s| s.kind == ActionKind::Update)
            .map(|s| &s.source_id)
            .collect();
        ids.sort_by_key(|id| id.as_str());
        ids.dedup();
        ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }
}
