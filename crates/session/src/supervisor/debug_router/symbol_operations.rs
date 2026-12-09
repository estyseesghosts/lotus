//! Symbol debug commands: disassembly, ELF binding, symbolization
//! and symbol resolution.

use std::io;

use lotus_protocol::debug::DebugCommand;

use super::super::debug_dispatch::bind_symbols;
use super::super::lock;
use super::super::session_handle::SessionHandle;
use super::super::AssetService;
use super::super::DebugCancellation;
use super::execution::check_lease;

pub(crate) async fn run(
    assets: &AssetService,
    handle: &SessionHandle,
    native: &mut crate::native_session::NativeSession,
    command: &DebugCommand,
    client: &str,
    scope: &super::super::DebugScope<'_>,
) -> io::Result<serde_json::Value> {
    if let DebugCommand::Disassemble {
        address,
        length,
        thumb,
    } = command
    {
        let result = native
            .debug(&DebugCommand::ReadMemory {
                address: *address,
                length: *length,
            })
            .await?;
        if let Some(cancellation) = scope.cancellation {
            cancellation.check()?;
        }
        let bytes: Vec<u8> =
            serde_json::from_value(result["bytes"].clone()).map_err(io::Error::other)?;
        let profile = crate::native_session::profile_hash(native).to_owned();
        crate::debug_image::validate(&handle.symbols, native).await?;
        let (source, dropped) = {
            let slot = lock(&handle.symbols, "SessionHandle.symbols");
            let source = slot
                .image
                .as_ref()
                .map(|image| Ok::<_, io::Error>((image.index.locate(*address)?, image.describe())))
                .transpose()?;
            (source, slot.dropped().map(str::to_string))
        };
        let text = crate::disassembly::decode(&handle.root, *address, &bytes, *thumb).await?;
        let mut result = serde_json::json!({"address":address,"bytes":bytes,"thumb":thumb,"assembly":text,
            "paused":result["paused"],"safe_point":true,"rasterizer_cache_flush":true,
            "profile_hash":profile, "epoch":result["epoch"]});
        if let Some((location, image)) = source {
            result["source"] = serde_json::to_value(location).map_err(io::Error::other)?;
            result["elf_sha256"] = image["elf_sha256"].clone();
            result["image"] = image;
        } else if let Some(reason) = dropped {
            result["symbols_unavailable"] = reason.into();
        }
        return Ok(result);
    }
    if let DebugCommand::LoadSymbols { asset } = command {
        check_lease(handle, client)?;
        let check = || scope.cancellation.map_or(Ok(()), DebugCancellation::check);
        return bind_symbols(assets, handle, native, asset, &check).await;
    }
    if let DebugCommand::Symbolize { addresses } = command {
        crate::debug_image::validate(&handle.symbols, native).await?;
        let slot = lock(&handle.symbols, "SessionHandle.symbols");
        let image = slot.image.as_ref().ok_or_else(|| slot.missing())?;
        let locations: io::Result<Vec<_>> = addresses
            .iter()
            .map(|address| image.index.locate(*address))
            .collect();
        return Ok(
            serde_json::json!({"locations":locations?, "elf_sha256":image.elf_sha256,
            "epoch":native.epoch(), "image":image.describe()}),
        );
    }
    if let DebugCommand::ResolveSymbol { query } = command {
        crate::debug_image::validate(&handle.symbols, native).await?;
        let slot = lock(&handle.symbols, "SessionHandle.symbols");
        let image = slot.image.as_ref().ok_or_else(|| slot.missing())?;
        return Ok(serde_json::json!({"addresses":image.index.resolve(query)?,
            "elf_sha256":image.elf_sha256, "epoch":native.epoch(), "image":image.describe()}));
    }
    Err(io::Error::other("unrouted symbol command"))
}
