//! Where one turn's files and processes live.
//!
//! This is a descriptor, not a second executor: the tools still hold their own
//! `RemoteFs`/`RemoteShell` clients. What it fixes is the decision itself. Before
//! this type, "is this turn remote?" was answered independently by every branch
//! in [`crate::builtin::all`], so a remote file surface plus a local shell was
//! representable by accident and impossible to name in a diagnostic.
//!
//! The two surfaces are deliberately independent. A host may read files over
//! SSH while running a local language server, or send commands to a remote
//! shell while editing the local checkout. A [`ExecutionWorld`] says which of
//! those is true instead of inferring it from whichever option happened to be
//! `Some`.

/// One surface a tool may reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionSurface {
    Local,
    Remote,
}

impl ExecutionSurface {
    pub fn is_remote(self) -> bool {
        matches!(self, ExecutionSurface::Remote)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ExecutionSurface::Local => "local",
            ExecutionSurface::Remote => "remote",
        }
    }
}

/// The two surfaces this turn's tools may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecutionWorld {
    files: ExecutionSurface,
    processes: ExecutionSurface,
}

impl ExecutionWorld {
    pub const fn local() -> Self {
        Self {
            files: ExecutionSurface::Local,
            processes: ExecutionSurface::Local,
        }
    }

    pub const fn from_surfaces(files: ExecutionSurface, processes: ExecutionSurface) -> Self {
        Self { files, processes }
    }

    pub fn files(self) -> ExecutionSurface {
        self.files
    }

    pub fn processes(self) -> ExecutionSurface {
        self.processes
    }

    /// Both surfaces are on this machine. A split world is not local even when
    /// one half is: the caller must name which half it is asking about.
    pub fn is_local(self) -> bool {
        self.files == ExecutionSurface::Local && self.processes == ExecutionSurface::Local
    }

    pub fn is_split(self) -> bool {
        self.files != self.processes
    }

    /// A short diagnostic string. It never claims a workspace path: the
    /// executor supplies that per call, and two calls in one turn may legally
    /// name different workspaces.
    pub fn describe(self) -> String {
        format!(
            "files={}, processes={}",
            self.files.as_str(),
            self.processes.as_str()
        )
    }
}

impl Default for ExecutionWorld {
    fn default() -> Self {
        Self::local()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_is_both_surfaces() {
        let world = ExecutionWorld::local();
        assert!(world.is_local());
        assert!(!world.is_split());
        assert_eq!(world.files(), ExecutionSurface::Local);
        assert_eq!(world.processes(), ExecutionSurface::Local);
    }

    #[test]
    fn a_split_world_names_each_half_and_is_not_local() {
        let world =
            ExecutionWorld::from_surfaces(ExecutionSurface::Remote, ExecutionSurface::Local);
        assert!(!world.is_local());
        assert!(world.is_split());
        assert_eq!(world.describe(), "files=remote, processes=local");
    }

    #[test]
    fn remote_processes_alone_are_still_a_remote_world() {
        let world =
            ExecutionWorld::from_surfaces(ExecutionSurface::Local, ExecutionSurface::Remote);
        assert!(!world.is_local());
        assert!(!world.files().is_remote());
        assert!(world.processes().is_remote());
    }
}
