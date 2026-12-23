use anyhow::{ensure, Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read};

pub const MAX_MODULE: usize = 1024 * 1024;
const MAX_MANIFEST: usize = 64 * 1024;

pub struct Package {
    pub definition: Value,
    pub module: Vec<u8>,
}

impl Package {
    pub fn from_archive(bytes: &[u8]) -> Result<Self> {
        let package = Self::read_archive(bytes)?;
        package.validate_archive()?;
        Ok(package)
    }

    pub fn read_archive(bytes: &[u8]) -> Result<Self> {
        ensure!(
            bytes.len() <= super::MAX_DEFINITION,
            "Wasm package exceeds size limit"
        );
        let mut archive =
            zip::ZipArchive::new(Cursor::new(bytes)).context("Invalid Wasm package ZIP")?;
        ensure!(
            archive.len() == 2,
            "Wasm package must contain exactly manifest.json and plugin.wasm"
        );
        let manifest = read(&mut archive, "manifest.json", MAX_MANIFEST)?;
        let definition: Value =
            serde_json::from_slice(&manifest).context("Invalid plugin manifest")?;
        let module = read(&mut archive, "plugin.wasm", MAX_MODULE)?;
        Ok(Self { definition, module })
    }

    pub fn validate_archive(&self) -> Result<()> {
        ensure!(
            super::package::is_wasm(&self.definition),
            "ZIP package must declare a Wasm plugin kind"
        );
        super::package::validate(&self.definition, true)?;
        verify_module(&self.module, manifest_digest(&self.definition)?)
    }

    pub fn json(definition: Value) -> Result<Self> {
        ensure!(
            !super::package::is_wasm(&definition),
            "Install Wasm plugins as ZIP packages"
        );
        Ok(Self {
            definition,
            module: Vec::new(),
        })
    }

    pub fn from_source(bytes: &[u8], file: &str) -> Result<Self> {
        if file.ends_with(".zip") {
            Self::from_archive(bytes)
        } else {
            Self::json(serde_json::from_slice(bytes).context("Invalid plugin JSON")?)
        }
    }
}

fn read(archive: &mut zip::ZipArchive<Cursor<&[u8]>>, name: &str, limit: usize) -> Result<Vec<u8>> {
    let file = archive
        .by_name(name)
        .with_context(|| format!("Wasm package is missing {name}"))?;
    ensure!(
        file.is_file() && !file.is_symlink() && file.size() <= limit as u64,
        "Invalid or oversized {name} in Wasm package"
    );
    let mut buffer = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut buffer)?;
    ensure!(buffer.len() <= limit, "{name} exceeds size limit");
    Ok(buffer)
}

pub fn verify_module(bytes: &[u8], digest: &str) -> Result<()> {
    ensure!(
        bytes.len() <= MAX_MODULE && bytes.starts_with(b"\0asm\x01\0\0\0"),
        "Invalid core Wasm module"
    );
    ensure!(
        crate::store::hex(&Sha256::digest(bytes)) == digest,
        "Wasm module digest mismatch"
    );
    Ok(())
}

pub fn manifest_digest(definition: &Value) -> Result<&str> {
    let wasm = definition["wasm"]
        .as_object()
        .context("Missing Wasm module metadata")?;
    ensure!(
        wasm.len() == 1,
        "Wasm module metadata must contain only sha256"
    );
    wasm.get("sha256")
        .and_then(Value::as_str)
        .filter(|s| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
        .context("Invalid Wasm module digest")
}

#[cfg(test)]
pub fn test_archive(definition: &Value, module: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    writer.start_file("manifest.json", options).unwrap();
    writer
        .write_all(&serde_json::to_vec(definition).unwrap())
        .unwrap();
    writer.start_file("plugin.wasm", options).unwrap();
    writer.write_all(module).unwrap();
    writer.finish().unwrap().into_inner()
}

#[cfg(test)]
pub fn test_digest(bytes: &[u8]) -> Value {
    serde_json::json!({"sha256": crate::store::hex(&Sha256::digest(bytes))})
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn archive_requires_two_bounded_regular_entries_with_a_valid_digest() -> Result<()> {
        let path = include_bytes!("../export/bundled/billcraft-folder.zip");
        let package = Package::from_archive(path)?;
        assert!(Package::json(package.definition.clone()).is_err());
        let mut invalid = package.definition.clone();
        invalid["wasm"]["base64"] = serde_json::json!("unreleased");
        assert!(Package::from_archive(&test_archive(&invalid, &package.module)).is_err());

        let mut wrong_module = package.module.clone();
        wrong_module.push(0);
        assert!(
            Package::from_archive(&test_archive(&package.definition, &wrong_module))
                .err()
                .unwrap()
                .to_string()
                .contains("digest mismatch")
        );

        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        writer.start_file("manifest.json", options)?;
        writer.write_all(&serde_json::to_vec(&package.definition)?)?;
        writer.start_file("../plugin.wasm", options)?;
        writer.write_all(&package.module)?;
        assert!(Package::from_archive(&writer.finish()?.into_inner()).is_err());
        Ok(())
    }
}
