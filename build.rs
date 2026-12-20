//! Build script emitting Git metadata via `vergen-gitcl`.

use anyhow::Result;
use vergen_gitcl::{Emitter, GitclBuilder};

fn main() -> Result<()> {
    // Emit only the Git metadata consumed by the binary and silence non-Git
    // fallback warnings (such as `cargo install` from a crates.io tarball).
    let gitcl = GitclBuilder::default()
        .sha(false)
        .commit_date(true)
        .build()?;
    Emitter::default()
        .quiet()
        .add_instructions(&gitcl)?
        .emit()?;
    Ok(())
}
