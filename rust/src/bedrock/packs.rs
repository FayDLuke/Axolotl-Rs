//! ResourcePackManager and per-session ResourcePacksPacketHandler.
use super::wire::{Packet, Reader};
use crate::network::NETWORK_VERSION;
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashSet, VecDeque},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::{Arc, Mutex},
};
use uuid::Uuid;
use zip::ZipArchive;

const CHUNK: u32 = 256 * 1024;
// These IDs refer to built-in packs already present on the client.
const CHEMISTRY: [(&str, &str); 7] = [
    ("b41c2785-c512-4a49-af56-3a87afd47c57", "1.21.30"),
    ("a4df0cb3-17be-4163-88d7-fcf7002b935d", "1.21.20"),
    ("d19adffe-a2e1-4b02-8436-ca4583368c89", "1.21.10"),
    ("85d5603d-2824-4b21-8044-34f441f4fce1", "1.21.0"),
    ("e977cd13-0a11-4618-96fb-03dfe9c43608", "1.20.60"),
    ("0674721c-a0aa-41a1-9ba8-1ed33ea3e7ed", "1.20.50"),
    ("0fba4063-dba1-4281-9b89-ff9390653530", "1.0.0"),
];

#[derive(Default, Deserialize)]
#[serde(default)]
struct Config {
    force_resources: bool,
    resource_stack: Option<Vec<String>>,
}
#[derive(Deserialize)]
struct Manifest {
    header: Header,
}
#[derive(Deserialize)]
struct Header {
    uuid: String,
    version: [u32; 3],
}
struct Pack {
    id: Uuid,
    version: String,
    size: u64,
    hash: [u8; 32],
    key: Vec<u8>,
    file: Arc<Mutex<File>>,
}
impl Pack {
    fn open(directory: &Path, name: &str) -> Result<Self> {
        let path = directory.join(name).canonicalize()?;
        ensure!(
            path.starts_with(directory)
                && matches!(
                    path.extension().and_then(|s| s.to_str()),
                    Some("zip" | "mcpack")
                )
                && path.is_file(),
            "invalid pack path"
        );
        let mut file = File::open(path)?;
        let header = {
            let mut archive = ZipArchive::new(&mut file)?;
            let path = archive
                .file_names()
                .filter(|n| *n == "manifest.json" || n.ends_with("/manifest.json"))
                .min_by_key(|n| n.len())
                .context("missing manifest")?
                .to_owned();
            let mut manifest = Vec::new();
            archive
                .by_name(&path)?
                .take(1_048_577)
                .read_to_end(&mut manifest)?;
            ensure!(manifest.len() <= 1_048_576, "oversized manifest");
            serde_json::from_slice::<Manifest>(
                manifest.strip_prefix(&[239, 187, 191]).unwrap_or(&manifest),
            )?
            .header
        };
        let id = Uuid::parse_str(&header.uuid)?;
        let [a, b, c] = header.version;
        let version = format!("{a}.{b}.{c}");
        let key_path = directory.join(format!("{name}.key"));
        let key = if key_path.try_exists()? {
            let key_path = key_path.canonicalize()?;
            ensure!(
                key_path.starts_with(directory) && key_path.is_file(),
                "invalid pack key path"
            );
            let mut bytes = Vec::new();
            File::open(key_path)?.take(35).read_to_end(&mut bytes)?;
            ensure!(bytes.len() <= 34, "invalid pack key length");
            while matches!(bytes.last(), Some(b'\r' | b'\n')) {
                bytes.pop();
            }
            ensure!(bytes.len() == 32, "invalid pack key length");
            bytes
        } else {
            Vec::new()
        };
        file.rewind()?;
        let mut digest = Sha256::new();
        let size = std::io::copy(&mut file, &mut digest)?;
        ensure!(
            size.div_ceil(u64::from(CHUNK)) <= u64::from(u32::MAX),
            "pack too large"
        );
        Ok(Self {
            id,
            version,
            size,
            hash: digest.finalize().into(),
            key,
            file: Arc::new(Mutex::new(file)),
        })
    }
    fn metadata(&self, chunk: u32) -> Packet {
        let mut p = Packet::new(0x52);
        p.string(&self.id.to_string());
        p.raw(&chunk.to_le_bytes());
        p.raw(&(self.size.div_ceil(u64::from(chunk)) as u32).to_le_bytes());
        p.raw(&self.size.to_le_bytes());
        p.bytes(&self.hash);
        p.raw(&[0, 6]);
        p
    }
}

#[derive(Default)]
pub struct Packs {
    force: bool,
    packs: Vec<Pack>,
}
impl Packs {
    pub fn load(directory: &Path) -> Result<Self> {
        let path = directory.join("resource_packs.yml");
        if !path.try_exists()? {
            return Ok(Self::default());
        }
        let cfg: Config = serde_yaml::from_reader(File::open(path)?)?;
        let directory = directory.canonicalize()?;
        let mut packs = Vec::new();
        let mut ids = HashSet::new();
        for name in cfg.resource_stack.unwrap_or_default() {
            let pack = Pack::open(&directory, &name)
                .with_context(|| format!("loading resource pack {name}"))?;
            ensure!(ids.insert(pack.id), "duplicate resource pack ID");
            packs.push(pack);
        }
        Ok(Self {
            force: cfg.force_resources,
            packs,
        })
    }
    pub fn info(&self) -> Packet {
        let mut p = Packet::new(6);
        p.raw(&[self.force as u8, 0, 0, 1]);
        p.raw(&[0; 16]);
        p.string("");
        p.uint(self.packs.len() as u32);
        for pack in &self.packs {
            super::peers::uuid(&mut p, pack.id);
            p.string(&pack.version);
            p.raw(&pack.size.to_le_bytes());
            p.bytes(&pack.key);
            p.string("");
            p.string(&pack.id.to_string());
            p.raw(&[0; 4]);
        }
        p
    }
    pub fn stack(&self) -> Packet {
        let mut p = Packet::new(7);
        p.raw(&[0]);
        p.uint((self.packs.len() + CHEMISTRY.len()) as u32);
        for pack in &self.packs {
            p.string(&pack.id.to_string());
            p.string(&pack.version);
            p.string("");
        }
        for (id, version) in CHEMISTRY {
            p.string(id);
            p.string(version);
            p.string("");
        }
        p.string(NETWORK_VERSION);
        p.raw(&[0; 6]);
        p
    }
    fn find(&self, id: &str) -> Result<&Pack> {
        let uuid = Uuid::parse_str(id)?;
        self.packs
            .iter()
            .find(|p| p.id == uuid)
            .context("unknown resource pack")
    }
}
#[derive(Default)]
pub struct Download {
    chunk: Option<u32>,
    metadata: bool,
    requested: HashSet<Uuid>,
    queued: HashSet<(Uuid, u32)>,
    pending: VecDeque<(Uuid, u32)>,
}
impl Download {
    pub(super) fn set_budget(&mut self, budget: usize) {
        self.chunk = Some(budget.clamp(1, CHUNK as usize) as u32);
    }
    fn chunk(&self) -> u32 {
        self.chunk.unwrap_or(CHUNK)
    }

    pub fn request(
        &mut self,
        manager: &Packs,
        r: &mut Reader<'_>,
        out: &mut Vec<Packet>,
    ) -> Result<()> {
        ensure!(!self.metadata, "duplicate metadata request");
        self.metadata = true;
        let count = r.uint()?;
        ensure!(
            count as usize <= manager.packs.len(),
            "too many requested packs"
        );
        for _ in 0..count {
            let pack = manager.find(r.string()?.split('_').next().unwrap())?;
            ensure!(self.requested.insert(pack.id), "duplicate pack");
            ensure!(
                pack.size.div_ceil(u64::from(self.chunk())) <= u64::from(u32::MAX),
                "too many resource pack chunks"
            );
            out.push(pack.metadata(self.chunk()));
        }
        Ok(())
    }
    pub fn enqueue(&mut self, manager: &Packs, r: &mut Reader<'_>) -> Result<()> {
        let pack = manager.find(r.string()?)?;
        let index = u32::from_le_bytes(r.take(4)?.try_into()?);
        r.end()?;
        let offset = u64::from(index) * u64::from(self.chunk());
        ensure!(
            self.requested.contains(&pack.id)
                && offset < pack.size
                && self.queued.insert((pack.id, index)),
            "invalid resource pack chunk"
        );
        self.pending.push_back((pack.id, index));
        Ok(())
    }
    pub fn pending(&self) -> bool {
        !self.pending.is_empty()
    }
    // Only allocate, read and compress this chunk after the preceding receipt.
    pub async fn next(&mut self, manager: &Packs) -> Result<Option<Vec<u8>>> {
        let Some((id, index)) = self.pending.pop_front() else {
            return Ok(None);
        };
        let pack = manager
            .packs
            .iter()
            .find(|p| p.id == id)
            .context("missing pack")?;
        let offset = u64::from(index) * u64::from(self.chunk());
        let n = (pack.size - offset).min(u64::from(self.chunk())) as usize;
        let file = pack.file.clone();
        tokio::task::spawn_blocking(move || {
            let mut p = Packet::new(0x53);
            p.string(&id.to_string());
            p.raw(&index.to_le_bytes());
            p.raw(&offset.to_le_bytes());
            p.uint(n as u32);
            let start = p.0.len();
            p.0.resize(start + n, 0);
            let mut file = file.lock().unwrap();
            file.seek(SeekFrom::Start(offset))?;
            file.read_exact(&mut p.0[start..])?;
            drop(file);
            super::wire::encode(&[p]).map(Some)
        })
        .await?
    }
}

#[cfg(test)]
pub mod fixture {
    use super::*;
    use std::{fs, io::Write, path::PathBuf};
    use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};
    pub const ID: &str = "38124625-7f52-4360-a41a-2b986307a2a3";
    pub struct Directory(pub PathBuf);
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    impl Directory {
        pub fn new() -> Result<Self> {
            let nonce = getrandom::u64().map_err(|e| anyhow::anyhow!(e.to_string()))?;
            let path = std::env::temp_dir().join(format!("axolotl-packs-{nonce}"));
            fs::create_dir(&path)?;
            let dir = Self(path);
            fs::write(
                dir.0.join("resource_packs.yml"),
                "force_resources: true\nresource_stack:\n  - demo.mcpack\n",
            )?;
            let mut zip = ZipWriter::new(File::create(dir.0.join("demo.mcpack"))?);
            zip.start_file(
                "nested/manifest.json",
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
            )?;
            let manifest =
                serde_json::json!({"header":{"name":"test","uuid":ID,"version":[1,2,3]}});
            zip.write_all(manifest.to_string().as_bytes())?;
            zip.start_file(
                "nested/data.bin",
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
            )?;
            let mut payload = vec![0; CHUNK as usize + 71];
            getrandom::fill(&mut payload).map_err(|e| anyhow::anyhow!(e.to_string()))?;
            zip.write_all(&payload)?;
            zip.finish()?;
            Ok(dir)
        }
    }
    #[tokio::test]
    async fn validate_download_order_and_key() -> Result<()> {
        let dir = Directory::new()?;
        let key = dir.0.join("demo.mcpack.key");
        fs::write(&key, b"short")?;
        assert!(Packs::load(&dir.0).is_err());
        fs::write(key, [b'a'; 32])?;
        let manager = Packs::load(&dir.0)?;
        let info = manager.info();
        let mut fields = Reader(&info.0);
        assert_eq!(fields.take(5)?, [6, 1, 0, 0, 1]);
        fields.take(17)?;
        assert_eq!(fields.uint()?, 1);
        fields.take(16)?;
        assert_eq!(fields.string()?, "1.2.3");
        fields.take(8)?;
        assert_eq!(fields.bytes()?, [b'a'; 32]);
        let mut transfer = Download::default();
        let mut request = Packet::default();
        request.string(ID);
        request.raw(&0u32.to_le_bytes());
        assert!(transfer.enqueue(&manager, &mut Reader(&request.0)).is_err());
        let mut list = Packet::default();
        list.uint(1);
        list.string(ID);
        transfer.request(&manager, &mut Reader(&list.0), &mut Vec::new())?;
        assert!(transfer
            .request(&manager, &mut Reader(&list.0), &mut Vec::new())
            .is_err());
        transfer.enqueue(&manager, &mut Reader(&request.0))?;
        assert!(transfer.pending());
        let chunk = transfer.next(&manager).await?.unwrap();
        assert_eq!(
            super::super::wire::split(&super::super::wire::decode(&chunk)?)?[0].0,
            0x53
        );
        assert!(transfer.next(&manager).await?.is_none());
        assert!(transfer.enqueue(&manager, &mut Reader(&request.0)).is_err());
        let mut invalid = Packet::default();
        invalid.string(ID);
        invalid.raw(&2u32.to_le_bytes());
        assert!(transfer.enqueue(&manager, &mut Reader(&invalid.0)).is_err());
        let stack = manager.stack();
        let mut r = Reader(&stack.0);
        assert_eq!(r.take(3)?, [7, 0, 8]);
        assert_eq!(r.string()?, ID);
        assert_eq!(r.string()?, "1.2.3");
        Ok(())
    }

    #[test]
    fn default_stack() -> Result<()> {
        let cfg: Config =
            serde_yaml::from_str(include_str!("../../../resources/resource_packs.yml"))?;
        assert!(cfg.resource_stack.unwrap_or_default().is_empty());
        let manager = Packs::default();
        assert_eq!(manager.info().0.len(), 23);
        let stack = manager.stack();
        let mut r = Reader(&stack.0);
        assert_eq!(r.take(3)?, [7, 0, 7]);
        for (id, v) in CHEMISTRY {
            assert_eq!(r.string()?, id);
            assert_eq!(r.string()?, v);
            assert_eq!(r.string()?, "");
        }
        assert_eq!(r.string()?, NETWORK_VERSION);
        assert_eq!(r.take(6)?, [0; 6]);
        r.end()
    }
}
