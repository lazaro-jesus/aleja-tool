// ramdump.rs — vuelca el ramdump de Sahara a ficheros.
//
// La sesión ya hizo el HELLO en modo Memory Debug (0x900e):
// dump_memory_to_dir() lee la tabla de regiones con
// SaharaSession::dump_memory y guarda cada región en un
// fichero del directorio pedido, con el nombre de fichero de
// la tabla del equipo (dump_memory() ya valida que no esté
// vacío ni traiga '/' o '\', así que no hay escape del
// directorio). Lo usan la GUI (panel Sahara) y la consola con
// el mismo comportamiento.

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;

use crate::core::bulk_channel::ChannelError;

use super::{SaharaDebugRegion, SaharaSession};

/// Lee el ramdump del equipo y guarda cada región en un
/// fichero del directorio pedido. Crea el directorio si no
/// existe. Devuelve las regiones con los bytes escritos por
/// fichero. Un directorio vacío usa "ramdump".
pub fn dump_memory_to_dir(
    session: &mut SaharaSession,
    dir: &str,
) -> Result<Vec<(SaharaDebugRegion, u64)>, ChannelError> {
    let dir = dir.trim();
    let dir = if dir.is_empty() { "ramdump" } else { dir };
    std::fs::create_dir_all(dir).map_err(|error| {
        ChannelError::Protocol(format!("could not create {dir}: {error}"))
    })?;
    let dir_path = PathBuf::from(dir);
    let mut files: HashMap<String, std::fs::File> = HashMap::new();
    let mut sizes: HashMap<String, u64> = HashMap::new();
    let regions = session.dump_memory(|region, chunk| {
        let file = match files.get_mut(&region.filename) {
            Some(file) => file,
            None => {
                let path: PathBuf = dir_path.join(&region.filename);
                let created = std::fs::File::create(&path).map_err(|error| {
                    ChannelError::Protocol(format!("could not create {path:?}: {error}"))
                })?;
                files.insert(region.filename.clone(), created);
                files.get_mut(&region.filename).expect("just inserted")
            }
        };
        file.write_all(chunk).map_err(|error| {
            ChannelError::Protocol(format!("could not write {}: {error}", region.filename))
        })?;
        *sizes.entry(region.filename.clone()).or_insert(0) += chunk.len() as u64;
        Ok(())
    })?;
    Ok(regions
        .into_iter()
        .map(|region| {
            let size = sizes.get(&region.filename).copied().unwrap_or(0);
            (region, size)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::super::sahara::{
        SaharaHello, SaharaMode, SAHARA_MEM_DEBUG64_CMD, SAHARA_DEBUG_REGION64_SIZE,
    };
    use super::super::transport::FakeEdlTransport;
    use super::*;

    /// Paquete Sahara (cmd u32 + longitud u32 + payload).
    fn packet(cmd: u32, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + payload.len());
        out.extend_from_slice(&cmd.to_le_bytes());
        out.extend_from_slice(&(8u32 + payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
        out
    }

    fn mem_debug64_packet(table_addr: u64, table_length: u64) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.extend_from_slice(&table_addr.to_le_bytes());
        payload.extend_from_slice(&table_length.to_le_bytes());
        packet(SAHARA_MEM_DEBUG64_CMD, &payload)
    }

    fn region64_entry(
        region_type: u64,
        addr: u64,
        length: u64,
        region: &str,
        filename: &str,
    ) -> Vec<u8> {
        let mut entry = vec![0u8; SAHARA_DEBUG_REGION64_SIZE];
        entry[0..8].copy_from_slice(&region_type.to_le_bytes());
        entry[8..16].copy_from_slice(&addr.to_le_bytes());
        entry[16..24].copy_from_slice(&length.to_le_bytes());
        entry[24..24 + region.len()].copy_from_slice(region.as_bytes());
        entry[44..44 + filename.len()].copy_from_slice(filename.as_bytes());
        entry
    }

    #[test]
    fn dump_memory_to_dir_writes_one_file_per_region() {
        let table = [
            region64_entry(1, 0x2000, 16, "DDR", "ddr.bin"),
            region64_entry(2, 0x3000, 8, "OCMEM", "ocmem.bin"),
        ]
        .concat();
        let region0: Vec<u8> = (0x20..0x30).collect();
        let region1: Vec<u8> = (0x40..0x48).collect();
        let mut exact = mem_debug64_packet(0x1000, table.len() as u64);
        exact.extend_from_slice(&table);
        exact.extend_from_slice(&region0);
        exact.extend_from_slice(&region1);
        let fake = FakeEdlTransport::new(vec![], exact);
        let mut session = SaharaSession::from_transport(Box::new(fake));
        session.hello = Some(SaharaHello {
            version: 2,
            compatible: 1,
            max_length: 0x4000,
            mode: SaharaMode::MemoryDebug,
        });
        let dir = std::env::temp_dir()
            .join(format!("aleja-ramdump-test-{}", std::process::id()));
        let dir_text = dir.to_string_lossy().into_owned();
        let regions = dump_memory_to_dir(&mut session, &dir_text).expect("ramdump to dir");
        assert_eq!(regions.len(), 2);
        assert_eq!(regions[0].0.filename, "ddr.bin");
        assert_eq!(regions[0].1, 16);
        assert_eq!(regions[1].0.filename, "ocmem.bin");
        assert_eq!(regions[1].1, 8);
        assert_eq!(
            std::fs::read(dir.join("ddr.bin")).expect("ddr.bin"),
            region0
        );
        assert_eq!(
            std::fs::read(dir.join("ocmem.bin")).expect("ocmem.bin"),
            region1
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
