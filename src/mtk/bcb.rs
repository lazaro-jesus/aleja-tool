// bcb.rs — Bootloader Control Block (BCB) para el Patch Misc.
//
// El BCB es el bloque de 1088 bytes que el bootloader lee de la
// partición `misc` al arrancar (AOSP `bootloader_message`,
// bootable/recovery/bootloader_message/include/bootloader_message/bootloader_message.h):
// si `command` es "boot-recovery" y `recovery` trae
// "--wipe_data", el bootloader entra en recovery y el recovery
// formatea la userdata. Es el mecanismo del "Format Userdata
// (Patch Misc Partition)" de EFT Pro (GSMZone §2.4).
//
// Este módulo es PURO: solo construye los bytes, sin hardware.
// El flujo que los escribe vive en patch_misc.rs.
//
// El formato es el público de AOSP y NO está confirmado contra
// un equipo real: la puerta de hardware (A125U1 o A505G) es la
// que lo confirma. Si alguna fuente contradice este layout, no
// se improvisa: se para y se dice.

/// Tamaño total del BCB (bootloader_message): 1088 bytes.
pub const BCB_LEN: usize = 1088;

/// Tamaño del campo `command` (32 B).
pub const BCB_COMMAND_LEN: usize = 32;
/// Tamaño del campo `status` (32 B).
pub const BCB_STATUS_LEN: usize = 32;
/// Tamaño del campo `recovery` (768 B).
pub const BCB_RECOVERY_LEN: usize = 768;
/// Tamaño del campo `stage` (32 B).
pub const BCB_STAGE_LEN: usize = 32;
/// Tamaño del campo `slot_suffix` (32 B).
pub const BCB_SLOT_SUFFIX_LEN: usize = 32;
/// Tamaño del campo `reserved` (192 B).
pub const BCB_RESERVED_LEN: usize = 192;

/// Offset del campo `command` dentro del BCB.
pub const BCB_COMMAND_OFFSET: usize = 0;
/// Offset del campo `status` dentro del BCB.
pub const BCB_STATUS_OFFSET: usize = BCB_COMMAND_OFFSET + BCB_COMMAND_LEN;
/// Offset del campo `recovery` dentro del BCB.
pub const BCB_RECOVERY_OFFSET: usize = BCB_STATUS_OFFSET + BCB_STATUS_LEN;
/// Offset del campo `stage` dentro del BCB.
pub const BCB_STAGE_OFFSET: usize = BCB_RECOVERY_OFFSET + BCB_RECOVERY_LEN;
/// Offset del campo `slot_suffix` dentro del BCB.
pub const BCB_SLOT_SUFFIX_OFFSET: usize = BCB_STAGE_OFFSET + BCB_STAGE_LEN;
/// Offset del campo `reserved` dentro del BCB.
pub const BCB_RESERVED_OFFSET: usize = BCB_SLOT_SUFFIX_OFFSET + BCB_SLOT_SUFFIX_LEN;

// El layout tiene que sumar exactamente BCB_LEN: si alguien
// cambia un tamaño, esto no compila en vez de escribir un BCB
// descuadrado en el equipo.
const _: () = assert!(
    BCB_COMMAND_LEN
        + BCB_STATUS_LEN
        + BCB_RECOVERY_LEN
        + BCB_STAGE_LEN
        + BCB_SLOT_SUFFIX_LEN
        + BCB_RESERVED_LEN
        == BCB_LEN,
    "BCB field sizes must add up to BCB_LEN"
);
const _: () = assert!(
    BCB_RESERVED_OFFSET + BCB_RESERVED_LEN == BCB_LEN,
    "BCB field offsets must end at BCB_LEN"
);

/// Comando que le dice al bootloader que arranque en recovery.
pub const BCB_COMMAND: &[u8] = b"boot-recovery";
/// Argumento del recovery: formatear la userdata.
pub const BCB_RECOVERY: &[u8] = b"--wipe_data\n";

/// Construye el BCB de "wipe data": `command` =
/// "boot-recovery" (NUL-terminado, resto a cero), `recovery` =
/// "--wipe_data\n" (resto a cero) y todo lo demás a cero
/// (`status`, `stage`, `slot_suffix`, `reserved`). Se escribe
/// tal cual en el offset 0 de `misc` (ver patch_misc.rs).
pub fn build_bcb_wipe_data() -> [u8; BCB_LEN] {
    let mut bcb = [0u8; BCB_LEN];
    bcb[BCB_COMMAND_OFFSET..BCB_COMMAND_OFFSET + BCB_COMMAND.len()].copy_from_slice(BCB_COMMAND);
    bcb[BCB_RECOVERY_OFFSET..BCB_RECOVERY_OFFSET + BCB_RECOVERY.len()]
        .copy_from_slice(BCB_RECOVERY);
    bcb
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bcb_layout_offsets_are_contiguous() {
        assert_eq!(BCB_COMMAND_OFFSET, 0);
        assert_eq!(BCB_STATUS_OFFSET, 32);
        assert_eq!(BCB_RECOVERY_OFFSET, 64);
        assert_eq!(BCB_STAGE_OFFSET, 832);
        assert_eq!(BCB_SLOT_SUFFIX_OFFSET, 864);
        assert_eq!(BCB_RESERVED_OFFSET, 896);
        assert_eq!(BCB_RESERVED_OFFSET + BCB_RESERVED_LEN, BCB_LEN);
    }

    #[test]
    fn bcb_wipe_data_is_1088_bytes_with_boot_recovery_command() {
        let bcb = build_bcb_wipe_data();
        assert_eq!(bcb.len(), BCB_LEN);
        // command: "boot-recovery" NUL-terminado, resto a cero.
        assert_eq!(&bcb[..BCB_COMMAND.len()], BCB_COMMAND);
        assert_eq!(bcb[BCB_COMMAND.len()], 0);
        assert!(bcb[BCB_COMMAND.len()..BCB_STATUS_OFFSET]
            .iter()
            .all(|byte| *byte == 0));
    }

    #[test]
    fn bcb_wipe_data_recovery_is_wipe_data() {
        let bcb = build_bcb_wipe_data();
        // recovery: "--wipe_data\n", resto a cero.
        assert_eq!(
            &bcb[BCB_RECOVERY_OFFSET..BCB_RECOVERY_OFFSET + BCB_RECOVERY.len()],
            BCB_RECOVERY
        );
        assert!(
            bcb[BCB_RECOVERY_OFFSET + BCB_RECOVERY.len()..BCB_STAGE_OFFSET]
                .iter()
                .all(|byte| *byte == 0)
        );
    }

    #[test]
    fn bcb_wipe_data_everything_else_is_zero() {
        // status, stage, slot_suffix y reserved: todo ceros.
        let bcb = build_bcb_wipe_data();
        assert!(bcb[BCB_STATUS_OFFSET..BCB_RECOVERY_OFFSET]
            .iter()
            .all(|byte| *byte == 0));
        assert!(bcb[BCB_STAGE_OFFSET..BCB_SLOT_SUFFIX_OFFSET]
            .iter()
            .all(|byte| *byte == 0));
        assert!(bcb[BCB_SLOT_SUFFIX_OFFSET..BCB_RESERVED_OFFSET]
            .iter()
            .all(|byte| *byte == 0));
        assert!(bcb[BCB_RESERVED_OFFSET..BCB_LEN]
            .iter()
            .all(|byte| *byte == 0));
    }

    #[test]
    fn bcb_wipe_data_has_no_stray_bytes() {
        // Ningún byte fuera de los dos campos con contenido:
        // el BCB entero son los dos literales y ceros.
        let bcb = build_bcb_wipe_data();
        let nonzero: Vec<(usize, u8)> = bcb
            .iter()
            .enumerate()
            .filter(|(_, byte)| **byte != 0)
            .map(|(index, byte)| (index, *byte))
            .collect();
        let expected: Vec<(usize, u8)> = BCB_COMMAND
            .iter()
            .enumerate()
            .map(|(index, byte)| (BCB_COMMAND_OFFSET + index, *byte))
            .chain(
                BCB_RECOVERY
                    .iter()
                    .enumerate()
                    .map(|(index, byte)| (BCB_RECOVERY_OFFSET + index, *byte)),
            )
            .collect();
        assert_eq!(nonzero, expected);
    }
}
