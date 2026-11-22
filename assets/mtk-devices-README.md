# Catálogo de dispositivos MTK — esquema

Archivo: `mtk-devices.json` (en esta misma carpeta).
Esquema formal: `mtk-devices.schema.json`.
Consumidor en ALEJA Tool: `src/mtk/devices.rs` (carga el JSON embebido con `include_str!`).

## Para qué sirve

Es un dato reutilizable e independiente del código de la herramienta:
un programa cualquiera puede leer este mismo archivo y saber, por
marca y modelo, qué ficheros necesita un equipo MediaTek (DA,
preloader, EMI) y cuál es su conjunto de particiones de "Wipe data".
ALEJA Tool lo usa para el selector de modelos de sus procedimientos
MTK (GUI y consola), pero el archivo no depende de ALEJA: es JSON
plano, sin lógica dentro.

Vive dentro del repo de ALEJA por ahora (decisión 2026-11-22); si
algún día se mueve a un repo aparte, el esquema no cambia.

## Estructura

```json
{
  "version": 1,
  "guide": "Guía corta de curado (texto libre, la ignora quien carga el archivo).",
  "devices": [ { ... }, { ... } ]
}
```

- `version` (número, obligatorio): versión del esquema. Hoy es 1.
  Si el esquema cambia de forma incompatible, sube el número y los
  consumidores viejos deben rechazar el archivo.
- `guide` (texto, opcional): guía de curado, para quien edita el
  archivo a mano. No es un dato del programa.
- `devices` (lista, obligatoria): un objeto por equipo. El
  `model_code` es único en toda la lista (no se repite).

## Campos de cada equipo

| Campo | Tipo | Obligatorio | Qué es |
|---|---|---|---|
| `brand` | texto | sí | Marca ("Samsung"). |
| `model` | texto | sí | Modelo comercial ("Galaxy A12"). |
| `model_code` | texto | sí | Código de modelo ("SM-A125U1"). Único en el catálogo. |
| `variant` | texto | no | Variante de firmware ("A125U1UES8CWL1"). Vacía si no se conoce. |
| `chipset` | texto | sí | Chipset ("MTK6765"). |
| `hw_code` | texto | no | HW code del chip, en hexadecimal con prefijo ("0x6765"). Vacío si no se conoce. |
| `da` | texto o null | no | DA que le corresponde, ruta relativa en `mtk-da/` ("da/oppo_2_MTK_AllInOne_DA.bin"). `null` = sin DA catalogado (la herramienta usa su DA por defecto). |
| `da_alternatives` | lista de textos | no | Otras DA que también valen para este equipo (rutas relativas en `mtk-da/`). |
| `preloader` | texto o null | no | Preloader del firmware stock, si se conoce (ruta o nombre). `null` = pendiente; el preloader no viaja en el zip, sale del firmware del equipo. |
| `emi` | texto o null | no | Blob EMI, si se conoce. `null` = pendiente; el EMI se extrae del preloader cuando lo hay. |
| `wipe_data_partitions` | lista de textos o null | no | Conjunto de particiones de "Wipe data" de este modelo. `null` = pendiente (ver abajo). |
| `wipe_data_source` | texto o null | no | Dónde se confirmó el conjunto (p. ej. "Recovery wipe data en A125U1UES8CWL1"). `null` = sin confirmar. |
| `notes` | texto | no | Notas del laboratorio. |

Los campos opcionales que falten se leen como vacíos (`""`, `[]` o
`null`, según el campo).

## El conjunto "Wipe data" por modelo

Regla actual (2026-11-22): "Wipe data" borra SOLO userdata. Los
conjuntos por modelo (cache, metadata, etc.) se irán agregando
después, según lo que se observe en la vida real en el recovery
de cada modelo.

- `wipe_data_partitions` es el campo extensible para eso: si un
  modelo lo tiene, ese es su conjunto; si está en `null`
  (pendiente), el valor por defecto es solo `["userdata"]`.
- Cómo se cura un conjunto: la fuente de verdad es el RECOVERY
  del propio teléfono. Al darle wipe data en el recovery, dice
  qué particiones borró/formateó; esas son las que van en
  `wipe_data_partitions`, con `wipe_data_source` diciendo dónde
  se vio. Nunca se inventa un conjunto.
- La tabla de particiones leída del teléfono (GPT/PMT) solo
  confirma que esas particiones existen antes de borrarlas;
  nunca define el conjunto. Si una partición del conjunto no
  está en la tabla, se salta con aviso.

## Cómo lo consume otro programa

1. Lee `mtk-devices.json` como JSON.
2. Comprueba `version` (hoy, 1).
3. Busca por `model_code` (o por `hw_code` si solo tiene el chip).
4. Usa `da` (y `da_alternatives` si la primera no sirve),
   `preloader`, `emi` y `wipe_data_partitions` (con `["userdata"]`
   por defecto si es `null`).
5. Valida contra `mtk-devices.schema.json` si quiere comprobar el
   archivo antes de usarlo.
