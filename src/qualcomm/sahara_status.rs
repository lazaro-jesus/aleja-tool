// sahara_status.rs — Nombres de los códigos de estado y de imagen de Sahara.
//
// Intended path in the tree: src/qualcomm/sahara_status.rs
// (register with `pub mod sahara_status;` in src/qualcomm/mod.rs;
// wiring patch: patch-02-sahara-status-wiring.diff)
//
// Fuente: SharpEDLClient, Class/EDLProtocol/SaharaStructs.cs
//   - SAHARA_STATUS64 (líneas 216-257) y SAHARA_STATUS (líneas 259-299):
//     tabla completa de NAK (0-36). Los códigos 0x21/0x22/0x23 de esa
//     tabla coinciden con los que sahara.rs ya mapea (qdl
//     sahara_status_str()): HASH_TABLE_AUTH_FAILURE = 33,
//     HASH_VERIFICATION_FAILURE = 34, HASH_TABLE_NOT_FOUND = 35.
//   - SAHARA_IMAGE_ID (líneas 167-201): ids de imagen 0-31.
//
// Solo diagnóstico: estas funciones nunca deciden control de flujo.
// El éxito de END_OF_IMAGE sigue siendo status == 0 (qdl), como
// hace hoy end_of_image_error() en sahara.rs.
//
// NOTA sobre 0 y 1: la referencia lista 1 como SUCCESS en su tabla
// de 64 bits (SAHARA_STATUS64) y 0 como NAK_INVALID_CMD, mientras
// que en la variante de 32 bits el 0 es el éxito de END_OF_IMAGE
// (qdl) y el 1 marca "protocolo de 64 bits" en el campo status del
// HELLO_RESP. Las dos lecturas conviven en el fuente de referencia
// sin distinguir el contexto del paquete. Aquí se documentan las
// dos y no se cambia ninguna decisión existente: si un END_OF_IMAGE
// llega con status 1, end_of_image_error() seguirá tratándolo como
// fallo (status != 0), que es lo conservador.

/// Descripción legible de un código de estado Sahara (END_OF_IMAGE,
/// DONE_RESP, HELLO_RESP). Códigos fuera de 0..=36 y fuera de los
/// extendidos conocidos devuelven "unknown Sahara status".
pub fn sahara_status_description(status: u32) -> &'static str {
    match status {
        0 => "success (END_OF_IMAGE status 0, qdl)",
        1 => "success in the 64-bit status table (SAHARA_STATUS64); also the 64-bit protocol marker in HELLO_RESP — see module note",
        2 => "NAK: protocol mismatch",
        3 => "NAK: invalid target protocol",
        4 => "NAK: invalid host protocol",
        5 => "NAK: invalid packet size",
        6 => "NAK: unexpected image id",
        7 => "NAK: invalid header size",
        8 => "NAK: invalid data size",
        9 => "NAK: invalid image type",
        10 => "NAK: invalid TX length",
        11 => "NAK: invalid RX length",
        12 => "NAK: general TX/RX error",
        13 => "NAK: read data error",
        14 => "NAK: unsupported number of program headers",
        15 => "NAK: invalid program header size",
        16 => "NAK: multiple shared segments",
        17 => "NAK: uninitialized program header location",
        18 => "NAK: invalid destination address",
        19 => "NAK: invalid image header data size",
        20 => "NAK: invalid ELF header",
        21 => "NAK: unknown host error",
        22 => "NAK: timeout receiving (RX)",
        23 => "NAK: timeout transmitting (TX)",
        24 => "NAK: invalid host mode",
        25 => "NAK: invalid memory read",
        26 => "NAK: invalid data size request",
        27 => "NAK: memory debug not supported",
        28 => "NAK: invalid mode switch",
        29 => "NAK: command execution failure",
        30 => "NAK: execute command invalid parameter",
        31 => "NAK: execute command unsupported",
        32 => "NAK: execute data invalid client command",
        33 => "NAK: hash table authentication failure (programmer signature rejected by secure boot)",
        34 => "NAK: hash verification failure (programmer signature rejected by secure boot)",
        35 => "NAK: hash table not found (programmer signature rejected by secure boot)",
        36 => "NAK: last code",
        // Códigos extendidos que usa sahara.rs (qdl): 0x2b es
        // "auth init failed", fuera de la tabla 0-36 de la referencia.
        0x2b => "NAK: authentication init failed (programmer signature rejected by secure boot)",
        _ => "unknown Sahara status",
    }
}

/// Nombre de un image_id Sahara (el que pide el equipo en READ_DATA /
/// READ_DATA64). Solo diagnóstico: upload_loader_multi() ya resuelve
/// los ids con el mapa; esto sirve para nombrarlos en los errores.
/// Sin llamante todavía.
#[allow(dead_code)]
pub fn sahara_image_id_name(image_id: u32) -> &'static str {
    match image_id {
        0 => "none",
        1 => "OEM SBL",
        2 => "AMSS",
        3 => "OCBL",
        4 => "hash",
        5 => "APPBL",
        6 => "APPS",
        7 => "host download",
        8 => "DSP1",
        9 => "FSBL",
        10 => "DBL",
        11 => "OSBL",
        12 => "DSP2",
        13 => "EHOSTDL (Firehose programmer)",
        14 => "Firehose",
        15 => "NOR programmer",
        16 => "RAMFS1",
        17 => "RAMFS2",
        18 => "ADSP Q5",
        19 => "APPS kernel",
        20 => "backup RAMFS",
        21 => "SBL1",
        22 => "SBL2",
        23 => "RPM",
        24 => "SBL3",
        25 => "TZ",
        26 => "SSD keys",
        27 => "generic",
        28 => "DSP3",
        29 => "ACDB",
        30 => "WDT",
        31 => "MBA",
        _ => "unknown image id",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_table_matches_the_auth_codes_sahara_rs_already_uses() {
        // Los tres códigos de rechazo de firma que sahara.rs mapea
        // a mano tienen que decir lo mismo aquí.
        assert!(sahara_status_description(0x21).contains("hash table authentication"));
        assert!(sahara_status_description(0x22).contains("hash verification"));
        assert!(sahara_status_description(0x23).contains("hash table not found"));
        assert!(sahara_status_description(0x2b).contains("authentication init failed"));
        // 0x25 (37) NO está en la tabla 0-36 de la referencia: es el
        // código qdl "sin entry address ELF válida", que sahara.rs
        // mapea por su cuenta. El NAK 25 decimal sí es "invalid
        // memory read".
        assert!(sahara_status_description(25).contains("invalid memory read"));
        assert_eq!(
            sahara_status_description(0x25),
            "unknown Sahara status"
        );
    }

    #[test]
    fn status_table_covers_every_nak_code() {
        for code in 2..=36u32 {
            assert_ne!(
                sahara_status_description(code),
                "unknown Sahara status",
                "status {code} has no description"
            );
        }
        assert_eq!(
            sahara_status_description(0x99),
            "unknown Sahara status"
        );
    }

    #[test]
    fn image_id_names_cover_the_firehose_ids() {
        assert_eq!(
            sahara_image_id_name(13),
            "EHOSTDL (Firehose programmer)"
        );
        assert_eq!(sahara_image_id_name(14), "Firehose");
        assert_eq!(sahara_image_id_name(99), "unknown image id");
    }
}
