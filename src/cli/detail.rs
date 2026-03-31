//! Artifact retrieval for progressive disclosure.

use anyhow::Result;

pub fn run(handle: String) -> Result<()> {
    let store = crate::artifacts::ArtifactStore::open()
        .ok_or_else(|| anyhow::anyhow!("Artifact store is unavailable"))?;
    let artifact = store.load(&handle)?;
    print!("{}", artifact.content);
    if !artifact.content.ends_with('\n') {
        println!();
    }
    if artifact.meta.truncated {
        println!(
            "[tpf detail: artifact truncated, showing {} of {} bytes]",
            artifact.meta.stored_bytes, artifact.meta.original_bytes
        );
    }
    Ok(())
}
