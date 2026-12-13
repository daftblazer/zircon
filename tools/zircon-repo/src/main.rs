//! `zircon-repo`: makes signed update packages (`.hpkg`), the files a drive carries in
//! `updates/` (see `docs/repository-format.md`).
//!
//!   zircon-repo keygen --name "Owner"                          a signing key
//!   zircon-repo pack <thing> --key <file.key> -o <drive>/updates   pack and sign one file
//!   zircon-repo check <drive>/updates                          verify every package
//!   zircon-repo index <folder>                                 list a folder's packages for a network source

use std::path::PathBuf;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(about = "Make and check signed Zircon update packages (.hpkg files in /updates/)")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Make a signing key: <out>/<name>.key (secret, keep it off media) and <name>.pub
    Keygen {
        /// The name the key signs for (shown to players: "Trust updates from ...")
        #[arg(long)]
        name: String,
        /// Default: $XDG_CONFIG_HOME/zircon-repo
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Pack and sign one thing into <out>/<kind>-<id>-<version>-<arch>.hpkg: a theme
    /// folder, or a system
    /// image (a `podman save --format oci-archive` file)
    Pack {
        thing: PathBuf,
        /// The secret key from `keygen`
        #[arg(long)]
        key: PathBuf,
        /// The folder to write into, e.g. <drive>/updates (made if missing)
        #[arg(short, long)]
        out: PathBuf,
        /// A theme's id (default: its folder name)
        #[arg(long)]
        id: Option<String>,
        /// The signer's name players see (default: the key's name)
        #[arg(long)]
        signer: Option<String>,
    },
    /// Verify every .hpkg in a folder (or in <drive>/updates) against the key it carries
    Check { dir: PathBuf },
    /// Write <dir>/index.toml, the listing of the packages in a folder that is served over HTTP(S)
    /// as an update source (`pack` keeps it current by itself)
    Index { dir: PathBuf },
}

fn main() -> Result<()> {
    match Cli::parse().cmd {
        Cmd::Keygen { name, out } => {
            let k = zircon_repo::keygen(&name, out)?;
            println!(
                "secret key  {} (keep it safe and off media)",
                k.secret.display()
            );
            println!("public key  {}", k.public.display());
            println!("key id      {}", k.id);
        }
        Cmd::Pack {
            thing,
            key,
            out,
            id,
            signer,
        } => {
            let p =
                zircon_repo::pack(&thing, &key, &out, &zircon_repo::PackOptions { id, signer })?;
            println!(
                "wrote {} ({} {} {}, {} MB, signed by \"{}\")",
                p.file.display(),
                p.kind,
                p.id,
                p.version,
                p.size >> 20,
                p.signer
            );
        }
        Cmd::Index { dir } => {
            let n = zircon_updates::net::write_index(&dir).map_err(anyhow::Error::msg)?;
            println!("listed {n} packages in {}/index.toml", dir.display());
        }
        Cmd::Check { dir } => {
            let r = zircon_repo::check(&dir)?;
            for p in &r.packages {
                let what = if p.file.is_empty() { "?" } else { &p.file };
                match &p.error {
                    None => println!("  {what}  {}  key {} ({}): OK", p.label, p.key_id, p.signer),
                    Some(e) => println!("  {what}  {e}"),
                }
            }
            if !r.ok() {
                bail!("some packages failed");
            }
        }
    }
    Ok(())
}
