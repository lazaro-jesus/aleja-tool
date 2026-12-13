# Grafo del código con Graphify

Este repositorio conserva el grafo estructural generado por Graphify:

- `graphify-out/graph.json`: símbolos y relaciones consultables.
- `graphify-out/GRAPH_REPORT.md`: resumen de los conceptos y conexiones.
- `graphify-out/cache/`: caché local, ignorada por Git.

El grafo se construye solo a partir del código y las dependencias Rust. No se procesan documentos ni se llama a un modelo; la extracción se ejecuta localmente y no requiere claves API.

## Regenerar

Instala el CLI oficial de Graphify en tu entorno de desarrollo y ejecuta desde la raíz:

```powershell
uv tool install graphifyy
graphify extract . --code-only --cargo
graphify cluster-only .
```

Ejecuta ambos comandos después de cambios estructurales para actualizar el grafo y el informe. `--code-only` evita la extracción semántica y `--cargo` añade las relaciones entre crates definidas en `Cargo.toml`. Conserva `graph.json` y `GRAPH_REPORT.md` en los commits; la caché se puede regenerar.

Sin un backend LLM configurado, los nombres de comunidad del informe permanecen genéricos (`Community N`); el grafo estructural se genera igualmente de forma local.

## Consultar

```powershell
graphify query "USB transport and protocol modules"
graphify path "BromSession" "MtkChannel"
graphify explain "open_interface"
graphify god-nodes --top 10
```

Las consultas trabajan sobre el grafo local. El grafo puede quedar desactualizado si se cambia el código sin regenerarlo; confirma siempre las conclusiones en los archivos fuente.
