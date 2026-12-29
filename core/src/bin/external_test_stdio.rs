//! Synthetic stdio server for process-pair tests. Built only with `external-memory`.

#[cfg(not(feature = "external-memory"))]
compile_error!("pith-external-test-stdio requires the external-memory feature");

use anyhow::{bail, Context, Result};
use pith_core::external::{kb_identity, serve_stdio, ClientIdentity, Runtime};
use pith_core::kb::Kb;
use std::env;
use std::io::{self, BufReader};
use std::path::PathBuf;

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let store = PathBuf::from(args.next().context("store path")?);
    let kb_root = PathBuf::from(args.next().context("kb path")?);
    let client = ClientIdentity::new(args.next().context("client handle")?)?;
    if args.next().is_some() {
        bail!("unexpected argument");
    }
    let kb = Kb::open(&kb_root)?;
    let mut runtime = Runtime::open(&store)?;
    runtime.set_feature_enabled(true);
    runtime.bind_owner_kb(&kb);
    if runtime.grant().is_none() {
        bail!("no device-local grant");
    }
    if runtime.grant().map(|grant| grant.kb.as_str()) != Some(kb_identity(&kb).as_str()) {
        bail!("grant is bound to a different knowledge base");
    }
    let channel = runtime.attach_pairing_channel()?;
    let capability = runtime.read_pairing_channel(&channel)?;
    let now = pith_core::external::unix_now();
    runtime.complete_pairing(&capability, &client, None, now)?;
    let stdin = io::stdin();
    let mut input = BufReader::new(stdin.lock());
    let mut output = io::stdout();
    serve_stdio(&mut runtime, &kb, &client, now, &mut input, &mut output)?;
    Ok(())
}
