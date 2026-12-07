// loaders.rs — programmers Firehose incluidos (modelo zip,
// como los DA de MTK).
//
// Los 84 loaders (bkerler/Loaders, GPLv3 — ver el informe del
// lote) los descarga build.rs del repo público qualcomm-loaders
// (si faltan en assets/qualcomm-firehose/) y aquí ya NO se
// incrustan en el .exe: viajan en el zip junto a él
// (aleja-tool.exe + qualcomm-firehose/) y se resuelven en disco
// con verificación de tamaño + SHA-256 contra la tabla de abajo
// (los hashes verificados en 2026-12-02, los mismos de
// build.rs). Si un fichero falta o está cambiado/corrupto, la
// resolución falla con un error que dice qué fichero y dónde se
// buscó: hay que volver a descomprimir el zip o recompilar para
// que build.rs los vuelva a bajar.
//
// Un loader es específico del SoC y a menudo va firmado por el
// OEM: que el SoC coincida no basta, el programmer también
// tiene que coincidir con el pkhash del equipo (el componente
// central del nombre del fichero en el repo bkerler/Loaders).
// Los 5 ficheros MELF (multi-imagen) necesitan el soporte de
// subida multi-imagen de Sahara; los 4 EM_M32 y el EM_RISCV
// son loaders para micros que no son el Cortex-A habitual.
//
// Los ficheros NO se suben al repo de aleja-tool (el conector
// no acepta binarios): se alojan en el repo qualcomm-loaders
// (pendiente de crear por el usuario) y build.rs los descarga
// de allí. Sin ese repo, la compilación solo avisa y el tool
// sigue funcionando con un loader elegido a mano.

use std::path::PathBuf;

use crate::core::assets::{bundled_dirs, resolve_in};

/// Un programmer Firehose incluido: fichero en
/// assets/qualcomm-firehose/, SoC al que va dirigido (según el
/// directorio del repo de origen), tamaño en bytes y SHA-256.
#[derive(Debug, Clone, Copy)]
pub struct LoaderAsset {
    /// Nombre del fichero en assets/qualcomm-firehose/.
    pub file: &'static str,
    /// SoC al que va dirigido ("MSM8936/MSM8939" es ambiguo:
    /// el directorio de origen nombra los dos).
    pub soc: &'static str,
    /// Tamaño en bytes.
    pub size: u64,
    /// SHA-256 en minúsculas.
    pub sha256: &'static str,
}

/// (fichero, SoC, tamaño, SHA-256). Los hashes son los
/// verificados en 2026-12-02 contra los ficheros del repo
/// bkerler/Loaders: si un fichero cambia, hay que actualizar
/// su hash aquí y en build.rs; si no, la resolución lo rechaza.
pub const LOADERS: &[LoaderAsset] = &[

    LoaderAsset { file: "0000000000000000_9fa110bffe90e4e9_fhprg_peek.bin", soc: "APQ8009", size: 283552, sha256: "bd2a76412dd2d7e9f24a1b1df358497695c3291fcf2d7820c717b6ecbabb17bb" },
    LoaderAsset { file: "0000000000000000_3d988ce2e52b1213_fhprg_peek.bin", soc: "APQ8009W", size: 283910, sha256: "bd43ff02e7c3b47da1baab3e566078d452a18c212c60b9515ae293680747c005" },
    LoaderAsset { file: "000520e100000000_cc3153a80293939b_fhprg_peek.bin", soc: "APQ8009W", size: 153728, sha256: "417ed617d6cdb1be7b2d1321287acc5397ba578d4ac861b35321e909c7936f1e" },
    LoaderAsset { file: "000550e100000000_92242cf8f6fad111_fhprg_peek.bin", soc: "APQ8017", size: 380636, sha256: "4cdcac4d42dd1060c7a7d2801a896b39b77b1e69be992de6c0bd2ae837dbdff1" },
    LoaderAsset { file: "000480e100000000_cc3153a80293939b_enprg_peek.bin", soc: "MDM9207", size: 97176, sha256: "8cd89982f77721021572d05aad0d9b1c5e822e8c8f4828abc5aaeb23fa4f5fcd" },
    LoaderAsset { file: "001070e100000000_d40eee56f3194665_prog_firehose_nand_mdm9x05.elf", soc: "MDM9X05", size: 454688, sha256: "dc0dac535eccd14c9fcd29e92a3c95e268d36e79271e99efb255044d3f870bc2" },
    LoaderAsset { file: "prog_firehose_nand_SARA-R422.elf", soc: "MDM9X05", size: 446976, sha256: "ca72406ff497f274745f15bbce9ffcb8689957b6eed121c9713824e033263166" },
    LoaderAsset { file: "prog_nand_firehose_9x06_LARA-R6001.mbn", soc: "MDM9X06", size: 143860, sha256: "b5ecb447a5a560aec233037a798ba097f4c1fc9d2596976eb2d4073f1e9d943c" },
    LoaderAsset { file: "000480e100000000_cc3153a80293939b_fhprg_9x07.mbn", soc: "MDM9X07", size: 132016, sha256: "5bfdaffeac9d308f02da146cf04e671e157ccfaf20875d4b702697cc0a3b3a31" },
    LoaderAsset { file: "NPRG9x07.mbn", soc: "MDM9X07", size: 96372, sha256: "2b1e6c7733ce7a2af46ba7884d6b550ea5bfcda7b9a42b51c46b2f4a47b5cae5" },
    LoaderAsset { file: "000320e100000000_cc3153a80293939b_fhprg_nand_sim7080.elf", soc: "MDM9X5X", size: 456816, sha256: "5dbdf1e73c7bd5874d0ce7366e604d3dfd893e3d341edabc597a761c0248405e" },
    LoaderAsset { file: "0007f0e100000000_cc3153a80293939b_fhprg_9x65_sdx20_quectel_em12_peek.bin", soc: "MDM9X6X", size: 123484, sha256: "a114ef6477fd3a580769dde069b210a827d569598614933408ff44b80848afa4" },
    LoaderAsset { file: "009600e100000000_3767512bcb320b2b_fhprg_peek.bin", soc: "MSM8909", size: 283368, sha256: "2dd6d53709f433b79f82a7fd97f0804595668d40f57c240414bf9024c4383c6e" },
    LoaderAsset { file: "007050e100000000_394a2e47cf830150_fhprg_peek.bin", soc: "MSM8916", size: 97972, sha256: "53f193500c03248f0d671ab57bfe9ca8a42967e97f28403294b4b3f854075aca" },
    LoaderAsset { file: "prog_emmc_firehose_8916_gucci_peek.mbn", soc: "MSM8916", size: 89028, sha256: "081b5fa07a28fd9702a54980a149fd4430e3686eb82e530181571c3f73bc0771" },
    LoaderAsset { file: "000560e100000000_49d087ca08c6e2ca_fhprg_peek.bin", soc: "MSM8917", size: 219032, sha256: "d7e761dd8f9f0c3bfe9af79f64fb9014e42ca3f5e64e3b737e57acb01397f309" },
    LoaderAsset { file: "0091b0e100000000_b4d82bcacd882b72_fhprg_peek.bin", soc: "MSM8929", size: 100840, sha256: "aec0073835361a9d2891a7159882b1652ff17a3641acd6b6cd2ce5eafb4da2c6" },
    LoaderAsset { file: "0004f0e100000000_49d087ca08c6e2ca_fhprg_peek.bin", soc: "MSM8937", size: 220604, sha256: "6ad34b5a64fffe86917aba0afe15a311e38577913549ccf2d561f49edcae4cd8" },
    LoaderAsset { file: "0004f0e100000000_57158eaf1814d78f_fhprg_peek.bin", soc: "MSM8937", size: 411692, sha256: "cb8272685fe7efd54af8752b0617cbeb63bafe8a90ab9f92558b1334545fabf5" },
    LoaderAsset { file: "0090b0e100000000_33a5b123f8ee0a74_fhprg_peek.bin", soc: "MSM8939", size: 101592, sha256: "72f674c5b607509f8b0a0e8d21b8ffe180b1d66540d3924877eaafc26e71d04d" },
    LoaderAsset { file: "0006b0e100007705_adcb7c0b68663755_fhprg_peek.bin", soc: "MSM8940", size: 410980, sha256: "1aa02757af4c4cceaf01d133aba4bb1eb206c005cf6e3d3c42a336ff47dce856" },
    LoaderAsset { file: "0006b0e100150062_6bc369511da9cadb_fhprg_peek.bin", soc: "MSM8952", size: 196680, sha256: "194b89c8f94b0821783493b0a0d5444f55e60dc84989f24f1bc24cea26a34fd9" },
    LoaderAsset { file: "000460e100000000_60be3e96593bd105_fhprg_peek.bin", soc: "MSM8953", size: 360840, sha256: "ece0d5f3fa6e0228890af653ba62494ec77735fe3dea63943c83222a0966c34d" },
    LoaderAsset { file: "daisy_prog_emmc_firehose_8953_ddr.mbn", soc: "MSM8953", size: 375912, sha256: "a64276cf84375aa0fecd91adf27eb291da80693772e78ee8bf34f85bdf0bc85b" },
    LoaderAsset { file: "rosy_prog_emmc_firehose_8953_ddr.mbn", soc: "MSM8953", size: 381672, sha256: "1358dd6a3b2e22a37563b957474a7486c8b728730a826c8ad78a7bbc9eff2d44" },
    LoaderAsset { file: "009900e100000000_cc3153a80293939b_fhprg_bqx5_peek.bin", soc: "MSM8976", size: 357176, sha256: "94d089780408ad70fd7cfa0076333b76cbeac1f09c657ebb30978ed7d507631c" },
    LoaderAsset { file: "009470e100000021_c3251d67b89a7c3a_fhprg_peek.bin", soc: "MSM8996", size: 489040, sha256: "4067730708b9db7828fcda5873af63799dcfbe5013c08e5b2edb8ce344c92b14" },
    LoaderAsset { file: "0005f0e100000000_b155b8bf19297f47_fhprg_peek.bin", soc: "MSM8996Pro", size: 453540, sha256: "c4bd40edddb9568574619210990119dcbf344413ca8b636dfe2774cff3b9e414" },
    LoaderAsset { file: "0005e0e100010000_a7b8b82545a98eca_fhprg_peek.bin", soc: "MSM8998_SDM835", size: 597616, sha256: "347ac636ef3e81bf39c41d45bbacb3eb9f28aee15d63ad71fae74e4f9437bd2d" },
    LoaderAsset { file: "0005e0e100010000_d6ab87bc95c89389_fhprg.bin", soc: "MSM8998_SDM835", size: 597168, sha256: "749f41caff3405f4d3aa8e7cf31099a184bf7e49cb7ae85efabf00344c8dfcf9" },
    LoaderAsset { file: "0005e0e12a7041db_de7a7d5af049e2a6_fhprg_peek_op5.bin", soc: "MSM8998_SDM835", size: 600192, sha256: "02ffdaa49cf25f7ff287cab82da0e4f943cabf6e6a4bfe31c3198d1c2cfa1185" },
    LoaderAsset { file: "3002000000010000_e1ee7e62029e7837_fhprg_peek.bin", soc: "MSM8998_SDM835", size: 599136, sha256: "3f8fb7a2c7a924b385e58239fa73713e73a5e8c83121ccab3021398ed1947cf1" },
    LoaderAsset { file: "prog_spinor_firehose_qca4020_lite_m4_threadx.mbn", soc: "QCA4020", size: 121020, sha256: "15f7c87e34b9375418107cb4f7dc3ce1f26270585ee178bbcc9d75036434fb0f" },
    LoaderAsset { file: "001860e100000000_d9357db88795b5a8_Qcm2290_ddr_fhprg.elf", soc: "QCM2290", size: 603348, sha256: "31bfaa2f66db4b722f50c412023d14c603886a0edee3768fe9ae428d5fa9cc5c" },
    LoaderAsset { file: "001750e100000000_d40eee56f3194665574109a39267724ae7944134cd53cb767e293d3c40497955bc8a4519ff992b031fadc6355015ac87.bin", soc: "QCM6125", size: 602588, sha256: "2a2123157b81d78701a54822305749d751d789e1cd83c15cea5bf891efab30e0" },
    LoaderAsset { file: "000b80e100000000_d40eee56f3194665_FHPRG.bin", soc: "SC8180X", size: 705080, sha256: "d6bb8b4fa548dd65865c228aac12e41b29b353f4982c43ccea7e874f9d05e993" },
    LoaderAsset { file: "0008e0e100000000_afca69d4235117e5_fhprg.bin", soc: "SDA845", size: 683636, sha256: "90ebb0851cad183e867fa56108757681d47f00f199faacfa1180cc434e7cea60" },
    LoaderAsset { file: "000ac0e100000000_7be49b72f9e43372_fhprg_asus_peek.bin", soc: "SDM630", size: 634384, sha256: "b3e409558677f9b280fed7851e8cc66f0079ad78ef0b07519a3a98d86c14d41b" },
    LoaderAsset { file: "3006000000010000_54736aebeaaf4167_fhprg.bin", soc: "SDM660", size: 629216, sha256: "b6323ea4532996d82251bec9d3a71f86af444861bbc200bc48fc2eb387401aea" },
    LoaderAsset { file: "jasmine_prog_emmc_firehose_Sdm660_ddr.elf", soc: "SDM660", size: 629136, sha256: "ab5e4cf367f9d64bb9f7d70dac8803915cf8706f21c969b4aed90e9889c259e4" },
    LoaderAsset { file: "jasmine_prog_emmc_firehose_Sdm660_lite.elf", soc: "SDM660", size: 628848, sha256: "ac209a1656cfccb347c7ee13587ed278ae6b6752df7fbc8b9408ac8ef7da1d2c" },
    LoaderAsset { file: "0014d0e100000000_d40eee56f3194665_FHPRG.bin", soc: "SDM662", size: 672124, sha256: "ebe49143d97005bbc0e1d47560a461a8f6692367493084cfb378cdaa43094217" },
    LoaderAsset { file: "6004000000010000_f8ab20526358c4fa_fhprg.bin", soc: "SDM710", size: 717460, sha256: "0cf0a2bd1f4fba5581e44bc485e0e48d665187939da5e09f53438ccee6a7304d" },
    LoaderAsset { file: "0008b0e100310000_1030cd12ce708f29_fhprg.bin", soc: "SDM845", size: 666737, sha256: "82808c5e09cd6a0743e8bde37d72177fa4fdd6612af4637191f264667ee1da13" },
    LoaderAsset { file: "0008b0e10051459b_dd7c5f2e53176bee_fhprg_op6t.bin", soc: "SDM845", size: 680769, sha256: "fbaa5b48e29b232fd7d4bb8e4ff64933efbbd8d3be67e084cb14611cae519043" },
    LoaderAsset { file: "0008b0e100720000_c924a35f39ce1cdd_fhprg_edlauth_poco_f1.bin", soc: "SDM845", size: 719652, sha256: "81d83dfbb6264c84c717c1b17ed087f5198140c775b4d6a5b313cce044e962c0" },
    LoaderAsset { file: "0007f0e100000000_d9357db88795b5a8_fhprg_sdx20_mdm9x65.bin", soc: "SDX20", size: 278016, sha256: "e4296bb5ee5a775239c7e16e8fccc60dbafa2c5690a897dd46fb4bf3bdbbe562" },
    LoaderAsset { file: "prog_firehose_sdx24_poorwills_em120r.mbn", soc: "SDX24", size: 278400, sha256: "4c07a2b5f315e6f2ac270c06b82f6b84bedc868a067874a19aebbab3d03c2eec" },
    LoaderAsset { file: "000970e100000000_3e84b8be95bb4d18_fhprg.bin", soc: "SDX24M", size: 278400, sha256: "a8559f8f77f9ad1c311c0a085da3f61519c3b9d0bd589b5d3950bb625f051e0c" },
    LoaderAsset { file: "prog_firehose_sdx35_rg255c.elf", soc: "SDX35", size: 1386920, sha256: "23918be9425a0d957a563378e4529d664cf944762e3169df70732f639c81e9ee" },
    LoaderAsset { file: "000CF0E100000000_d9357db88795b5a8_fhprg.bin", soc: "SDX55", size: 274304, sha256: "4819b3419dbc0beebfcb8965fa866ec6faa85869c7aefba60140bb05fe68141d" },
    LoaderAsset { file: "prog_firehose_lite_olympicle_rm520fg.elf", soc: "SDX62", size: 684032, sha256: "8e784adff4f481768da5fbf65477b5603b0a19aed9248ef9b7d6122bad291691" },
    LoaderAsset { file: "prog_firehose_sdx7x_pinnaclesle_rm551eg_rm550v.elf", soc: "SDX7x", size: 2015016, sha256: "96d65a2f4d8c2efcc2a6254ab9a41cce37e7a8784bb8b72f2e3b7422ba6675e8" },
    LoaderAsset { file: "0016F0E100000000_d9357db88795b5a8_fhprg.bin", soc: "SM4350", size: 698440, sha256: "0cb39acb5655224368bd56f221da139cc3a89c296d9fc7f670a6504e0848b14c" },
    LoaderAsset { file: "mannar_prog_firehose_lite.elf", soc: "SM4350", size: 698312, sha256: "1f36fc8d9e6ce81539954f361855c112885b89ee2d9255b46864c55121e84306" },
    LoaderAsset { file: "prog_firehose_life_ddr_patched_Kamorta.elf", soc: "SM4350", size: 668796, sha256: "2012d145fcdc863b9cdd7eeecf81543cf66a2a8302f39898561fccd92368edc6" },
    LoaderAsset { file: "prog_ufs_firehose_sm6250_ddr.elf", soc: "SM6250", size: 683644, sha256: "8049a15991cb8a07f7a056dbdf67d1d8190a8df6fd822505d2d3f0f06517db67" },
    LoaderAsset { file: "0000000000510000_22f415bec935e3cb_fhprg_rmx3471_695_SM6375.bin", soc: "SM6375", size: 710044, sha256: "bd2efc763b080df767fa3b61a9a7d94ecd989dbc1a4d99617ea1442b5f866763" },
    LoaderAsset { file: "000e60e100720000_1bebe3863a6781db_fhprg_edlauth.bin", soc: "SM7150", size: 672252, sha256: "ef74d89bebebbd256f302bbcf665ff89bdca012715459ae2da46f41159c0de7a" },
    LoaderAsset { file: "000e60e102e80000_0910896970477138_fhprg.bin", soc: "SM7150", size: 680316, sha256: "7dab284c8c72d048022070839d871d7b6e417958754b7f90d1be3c217d047282" },
    LoaderAsset { file: "a525f_bitc.elf", soc: "SM7150", size: 691820, sha256: "e13978a7011e5d2471ca1750c5ae046b628b71e66055d81c1c4861d20aae984e" },
    LoaderAsset { file: "0000000000720000_1bebe3863a6781db_fhprg.bin", soc: "SM7250", size: 685368, sha256: "a54ba76fd0b2daab425037d1bc94e5eb0f1452e09edab80e947f675bb1dc6005" },
    LoaderAsset { file: "0011e0e100515141_e5d0b832cebbf1c6_fhprg_opnord.bin", soc: "SM7250", size: 700416, sha256: "e18ea7d86d69b82fb6330aa2747074ef17ffbd31671ed0114c2de786f9119903" },
    LoaderAsset { file: "000a50e100290025_7e5acfff90370967_fhprg_zs660kl.bin", soc: "SM8150", size: 716392, sha256: "6353db47ba9ef8bd46516a9bd501cbbf9be9718fe55569e751401a16561be022" },
    LoaderAsset { file: "000a50e10029003c_ec70ff124179a138_fhprg.bin", soc: "SM8150", size: 692944, sha256: "c4bec8f29e36d11ca134780c9c9adb850f72c81e123029f56fea8333fdcd0b3a" },
    LoaderAsset { file: "000a50e100514985_2acf3a85fde334e2_fhprg_op7t.bin", soc: "SM8150", size: 740576, sha256: "a8b335c049523b0d10d2f91c05c802d7a2b4859386bc93745abd06940060ac78" },
    LoaderAsset { file: "000a50e100720000_1bebe3863a6781db_fhprg_sdm855_edlauth_xiaomi.bin", soc: "SM8150", size: 744768, sha256: "61aab8f2ee515624203abefd3ac0834af9d8a61d1792e308cb841af4866dbde6" },
    LoaderAsset { file: "0000000000200000_18f91cb107db16e7_fhprg.bin", soc: "SM8250", size: 737056, sha256: "6c0f373c0be9bf5bb54c10953dfce69a575dc92501365b1cbc625b5ef575d74d" },
    LoaderAsset { file: "000c30e100310000_e746e34f737403f4_fhprg.bin", soc: "SM8250", size: 1048576, sha256: "9393b1c0f190d5e96f562676db26e31782d130780cc5ef1326d032b0e846e84e" },
    LoaderAsset { file: "000c30e100514d6d_7c15a98db4e70963_fhprg_op8_op8tmo_op8t_op8ttmo.bin", soc: "SM8250", size: 715264, sha256: "549073e67f582c1b2ba502ba94525efd8cdf0f148d9c7eb8997b9c0fd85f09e2" },
    LoaderAsset { file: "0000000000200000_57221a57066a14e0_fhprg.bin", soc: "SM8350", size: 980616, sha256: "ff74536ddbb124fe8d5b086a393e2b6398a4a6b9c9149f69ec0da7b233a26550" },
    LoaderAsset { file: "0000000000200000_585960a380533c2c_fhprg.bin", soc: "SM8350", size: 984720, sha256: "0240c3f69656f3b05fa0de3aab776d7100c2a16ecbb9fe2f9f2e9782bccc4d68" },
    LoaderAsset { file: "001350e100514d67_a26bc25799770106_fhprg_op9.bin", soc: "SM8350", size: 976504, sha256: "3c2cf2433413f4dde81c641c142739c7839d6bb06927d993c4f09bb9a90288fc" },
    LoaderAsset { file: "001350e102e80000_61a5edda27fb2850_fhprg.bin", soc: "SM8350", size: 923360, sha256: "7445eb694086bf17ae0c94ab040aad0a9da7a87be019d73023e163323c19e3d2" },
    LoaderAsset { file: "firehoseRM6R.elf", soc: "SM8350", size: 956040, sha256: "a144ddc47efcefaaf12ab1da7a146659f22c78dd441dadf3f25ce038ecc0b22a" },
    LoaderAsset { file: "prog_firehose_ddr.elf", soc: "SM8350", size: 947952, sha256: "15f67c8c89471ba07301723ff89e578fc2441bf8c1156ec7f926c7692087682b" },
    LoaderAsset { file: "0000000000020000_467f3020c4cc788d_fhprg_op10pro.bin", soc: "SM8450", size: 1546780, sha256: "507c587588580fc24827b19a1d474434ab796bc0d6464387dc9b5e2295fb5fde" },
    LoaderAsset { file: "0000000000020000_467f3020c4cc788d_fhprg.bin", soc: "SM8550", size: 1715044, sha256: "772fd7db7ae6ae8173cfa15981b32f585a1a5ce33e8408a192e6e8d861dfd718" },
    LoaderAsset { file: "0000000000030000_467f3020c4cc788d_fhprg_8E_noauth.bin", soc: "SM8750", size: 1697740, sha256: "95bd33db724706db5da03882c65783d01338df6159ce563be0ce1b963d83668d" },
    LoaderAsset { file: "000b80e100200000_bd0eb2e36a4b2881_fhprg_sc8180xp.bin", soc: "SC8180X", size: 711396, sha256: "2dc17257688b8a7d43efcca5eaa6e84129820ccf2973cd01088e1c9aa6c87530" },
    LoaderAsset { file: "001920E100200000_4A14C27B518909E1_fhprg.elf", soc: "SM7325", size: 1011056, sha256: "50a072d990e7087e74d75d33afc60942c00e8d5065aa929b984c3777ea673953" },
    LoaderAsset { file: "001A90E100000000_d9357db88795b5a8_fhprg.bin", soc: "strait", size: 704012, sha256: "77ce896ffc1d2bd178cb45e3e4b00051a2b77e434f8df96ef387752f8ebc73d7" },
    LoaderAsset { file: "strait_prog_firehose_lite.elf", soc: "strait", size: 703948, sha256: "168b3566edb3b373c0a6a83a548598d2adf82e4f0f7838629418bd5e2450d70a" },
    LoaderAsset { file: "0000000000000000_0adf1fda0f90b53a_fhprg_peek.bin", soc: "MSM8936/MSM8939", size: 100896, sha256: "0573edb45ce1a0d9994b3f26cd7769a916476b0cfb143ec9a50a4813e9650385" },
];

/// SoCs con al menos un loader incluido, ordenados y sin
/// repetir. "MSM8936/MSM8939" es una sola etiqueta ambigua.
pub fn socs() -> Vec<&'static str> {
    let mut socs: Vec<&'static str> = LOADERS.iter().map(|loader| loader.soc).collect();
    socs.sort_unstable();
    socs.dedup();
    socs
}

/// Loaders incluidos para un SoC (en el orden de la tabla).
pub fn loaders_for_soc(soc: &str) -> Vec<&'static LoaderAsset> {
    LOADERS.iter().filter(|loader| loader.soc == soc).collect()
}

/// Resuelve un loader incluido en disco (con verificación de
/// tamaño + SHA-256) y devuelve su ruta absoluta. Falla si el
/// fichero no está en la tabla o no se encuentra verificado en
/// ninguna carpeta base.
pub fn resolve_loader(file: &str) -> Result<PathBuf, String> {
    let Some(entry) = LOADERS.iter().find(|loader| loader.file == file) else {
        return Err(format!(
            "loader \"{file}\" no está en la tabla de loaders incluidos"
        ));
    };
    resolve_in(
        &bundled_dirs("qualcomm-firehose"),
        entry.file,
        entry.size,
        entry.sha256,
    )
}

/// Verifica todos los loaders incluidos (resolución en disco
/// con tamaño + SHA-256) y devuelve un resultado por fichero.
/// No descarga nada: la descarga es trabajo de build.rs.
pub fn verify_all_loaders() -> Vec<(&'static str, Result<(), String>)> {
    LOADERS
        .iter()
        .map(|loader| {
            let result = resolve_in(
                &bundled_dirs("qualcomm-firehose"),
                loader.file,
                loader.size,
                loader.sha256,
            )
            .map(|_| ());
            (loader.file, result)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{loaders_for_soc, resolve_loader, socs, verify_all_loaders, LOADERS};

    #[test]
    fn table_has_84_loaders_with_valid_hashes() {
        assert_eq!(LOADERS.len(), 84);
        let mut names: Vec<&str> = LOADERS.iter().map(|loader| loader.file).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(
            names.len(),
            84,
            "hay nombres de fichero repetidos en la tabla"
        );
        for loader in LOADERS {
            assert!(!loader.file.is_empty(), "fichero vacío en la tabla");
            assert!(!loader.soc.is_empty(), "SoC vacío en {}", loader.file);
            assert!(loader.size > 0, "tamaño 0 en {}", loader.file);
            assert_eq!(loader.sha256.len(), 64, "SHA-256 corto en {}", loader.file);
            assert!(
                loader.sha256.chars().all(|c| c.is_ascii_hexdigit()),
                "SHA-256 no hexadecimal en {}",
                loader.file
            );
        }
    }

    #[test]
    fn socs_are_sorted_unique_and_cover_the_table() {
        let socs = socs();
        assert!(!socs.is_empty());
        let mut sorted = socs.clone();
        sorted.sort_unstable();
        assert_eq!(socs, sorted, "socs() no está ordenado");
        let mut deduped = socs.clone();
        deduped.dedup();
        assert_eq!(socs, deduped, "socs() tiene repetidos");
        for loader in LOADERS {
            assert!(
                socs.contains(&loader.soc),
                "SoC {} sin entrada en socs()",
                loader.soc
            );
        }
        // El SoC ambiguo del directorio msm8936_8939 se registra tal cual.
        assert!(socs.contains(&"MSM8936/MSM8939"));
    }

    #[test]
    fn loaders_for_soc_only_returns_that_soc() {
        for soc in socs() {
            let loaders = loaders_for_soc(soc);
            assert!(!loaders.is_empty(), "SoC {soc} sin loaders");
            for loader in loaders {
                assert_eq!(loader.soc, soc);
            }
        }
        assert!(loaders_for_soc("NO_SUCH_SOC").is_empty());
    }

    #[test]
    fn resolve_unknown_loader_fails_without_touching_disk() {
        let error = resolve_loader("no_existe.bin").unwrap_err();
        assert!(error.contains("no está en la tabla"), "{error}");
    }

    #[test]
    fn verify_all_loaders_returns_one_result_per_entry() {
        // No exige que los ficheros existan en esta máquina
        // (en un clon sin assets son Err): solo que hay un
        // resultado por entrada de la tabla.
        assert_eq!(verify_all_loaders().len(), LOADERS.len());
    }
}
