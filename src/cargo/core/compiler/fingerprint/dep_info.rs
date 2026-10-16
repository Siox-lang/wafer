//! Types and functions managing dep-info files.
//! For more, see [the documentation] in the `fingerprint` module.
//!
//! [the documentation]: crate::core::compiler::fingerprint#dep-info-files
// Modified for Wafer: Sioxc wire inputs share Cargo's dependency encoding/freshness.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::io;
use std::io::Read;
use std::path::Path;
use std::path::PathBuf;
use std::str;
use std::str::FromStr;
use std::sync::Arc;

use anyhow::bail;
use cargo_util::ProcessBuilder;
use cargo_util::Sha256;
use cargo_util::paths;

use crate::CARGO_ENV;
use crate::CargoResult;
use crate::core::manifest::ManifestMetadata;

#[cfg(test)]
mod tests;

/// The current format version of [`EncodedDepInfo`].
const CURRENT_ENCODED_DEP_INFO_VERSION: u8 = 1;

/// Wire format produced by the compiler, before the shared cache encoding.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DepInfoFormat {
    /// Upstream rustc dependency/checksum/environment records.
    Rustc,
    /// Sioxc's complete, literal-path source dependency rule.
    Sioxc,
    /// Same Sioxc wire format, requiring native link-input role records.
    SioxcNativeTest,
}

/// Decoded compiler dependency inputs. The legacy name is retained for Cargo's callers;
/// both compiler-specific wire readers use the same encoding/freshness data.
#[derive(Default)]
pub struct RustcDepInfo {
    /// The list of files that the main target in the dep-info file depends on.
    ///
    /// The optional checksums are parsed from the special `# checksum:...` comments.
    /// Sioxc link-input roles instead receive adapter-measured cache checksums.
    pub files: HashMap<PathBuf, Option<(u64, Checksum)>>,
    /// The list of environment variables we found that the rustc compilation
    /// depends on.
    ///
    /// The first element of the pair is the name of the env var and the second
    /// item is the value. `Some` means that the env var was set, and `None`
    /// means that the env var wasn't actually set and the compilation depends
    /// on it not being set.
    ///
    /// These are from the special `# env-var:...` comments.
    pub env: Vec<(String, Option<String>)>,
}

/// Tells the associated path in [`EncodedDepInfo::files`] is relative to package root,
/// target root, or absolute.
#[derive(Debug, Eq, PartialEq, Hash, Copy, Clone)]
pub enum DepInfoPathType {
    /// src/, e.g. src/lib.rs
    PackageRootRelative,
    /// {build-dir}/debug/deps/lib...
    /// or an absolute path /.../sysroot/...
    BuildRootRelative,
}

/// Same as [`RustcDepInfo`] except avoids absolute paths as much as possible to
/// allow moving around the target directory.
///
/// This is also stored in an optimized format to make parsing it fast because
/// Cargo will read it for crates on all future compilations.
///
/// Currently the format looks like:
///
/// ```text
/// +--------+---------+------------+------------+---------------+---------------+
/// | marker | version | # of files | file paths | # of env vars | env var pairs |
/// +--------+---------+------------+------------+---------------+---------------+
/// ```
///
/// Each field represents
///
/// * _Marker_ --- A magic marker to ensure that older Cargoes, which only
///   recognize format v0 (prior to checksum support in [`f4ca7390`]), do not
///   proceed with parsing newer formats. Since [`EncodedDepInfo`] is merely
///   an optimization, and to avoid adding complexity, Cargo recognizes only
///   one version of [`CURRENT_ENCODED_DEP_INFO_VERSION`].
///   The current layout looks like this
///   ```text
///   +----------------------------+
///   | [0x01 0x00 0x00 0x00 0xff] |
///   +----------------------------+
///   ```
///   These bytes will be interpreted as "one file tracked and an invalid
///   [`DepInfoPathType`] variant with 255" by older Cargoes, causing them to
///   stop parsing. This could prevent problematic parsing as noted in
///   rust-lang/cargo#14712.
/// * _Version_ --- The current format version.
/// * _Number of files/envs_ --- A `u32` representing the number of things.
/// * _File paths_ --- Zero or more paths of files the dep-info file depends on.
///   Each path is encoded as the following:
///
///   ```text
///   +-----------+-------------+------------+---------------+-----------+-------+
///   | path type | len of path | path bytes | cksum exists? | file size | cksum |
///   +-----------+-------------+------------+---------------+-----------+-------+
///   ```
/// * _Env var pairs_ --- Zero or more env vars the dep-info file depends on.
///   Each env key-value pair is encoded as the following:
///   ```text
///   +------------+-----------+---------------+--------------+-------------+
///   | len of key | key bytes | value exists? | len of value | value bytes |
///   +------------+-----------+---------------+--------------+-------------+
///   ```
///
/// [`f4ca7390`]: https://github.com/rust-lang/cargo/commit/f4ca739073185ea5e1148ff100bb4a06d3bf721d
#[derive(Default, Debug, PartialEq, Eq)]
pub struct EncodedDepInfo {
    pub files: Vec<(DepInfoPathType, PathBuf, Option<(u64, String)>)>,
    pub env: Vec<(String, Option<String>)>,
}

impl EncodedDepInfo {
    pub fn parse(mut bytes: &[u8]) -> Option<EncodedDepInfo> {
        let bytes = &mut bytes;
        read_magic_marker(bytes)?;
        let version = read_u8(bytes)?;
        if version != CURRENT_ENCODED_DEP_INFO_VERSION {
            return None;
        }

        let nfiles = read_usize(bytes)?;
        let mut files = Vec::with_capacity(nfiles);
        for _ in 0..nfiles {
            let ty = match read_u8(bytes)? {
                0 => DepInfoPathType::PackageRootRelative,
                1 => DepInfoPathType::BuildRootRelative,
                _ => return None,
            };
            let path_bytes = read_bytes(bytes)?;
            let path = paths::bytes2path(path_bytes).ok()?;
            let has_checksum = read_bool(bytes)?;
            let checksum_info = has_checksum
                .then(|| {
                    let file_len = read_u64(bytes);
                    let checksum_string = read_bytes(bytes)
                        .map(Vec::from)
                        .and_then(|v| String::from_utf8(v).ok());
                    file_len.zip(checksum_string)
                })
                .flatten();
            files.push((ty, path, checksum_info));
        }

        let nenv = read_usize(bytes)?;
        let mut env = Vec::with_capacity(nenv);
        for _ in 0..nenv {
            let key = str::from_utf8(read_bytes(bytes)?).ok()?.to_string();
            let val = match read_u8(bytes)? {
                0 => None,
                1 => Some(str::from_utf8(read_bytes(bytes)?).ok()?.to_string()),
                _ => return None,
            };
            env.push((key, val));
        }
        return Some(EncodedDepInfo { files, env });

        /// See [`EncodedDepInfo`] for why a magic marker exists.
        fn read_magic_marker(bytes: &mut &[u8]) -> Option<()> {
            let _size = read_usize(bytes)?;
            let path_type = read_u8(bytes)?;
            if path_type != u8::MAX {
                // Old depinfo. Give up parsing it.
                None
            } else {
                Some(())
            }
        }

        fn read_usize(bytes: &mut &[u8]) -> Option<usize> {
            let ret = bytes.get(..4)?;
            *bytes = &bytes[4..];
            Some(u32::from_le_bytes(ret.try_into().unwrap()) as usize)
        }

        fn read_u64(bytes: &mut &[u8]) -> Option<u64> {
            let ret = bytes.get(..8)?;
            *bytes = &bytes[8..];
            Some(u64::from_le_bytes(ret.try_into().unwrap()))
        }

        fn read_bool(bytes: &mut &[u8]) -> Option<bool> {
            read_u8(bytes).map(|b| b != 0)
        }

        fn read_u8(bytes: &mut &[u8]) -> Option<u8> {
            let ret = *bytes.get(0)?;
            *bytes = &bytes[1..];
            Some(ret)
        }

        fn read_bytes<'a>(bytes: &mut &'a [u8]) -> Option<&'a [u8]> {
            let n = read_usize(bytes)? as usize;
            let ret = bytes.get(..n)?;
            *bytes = &bytes[n..];
            Some(ret)
        }
    }

    pub fn serialize(&self) -> CargoResult<Vec<u8>> {
        let mut ret = Vec::new();
        let dst = &mut ret;

        write_magic_marker(dst);
        dst.push(CURRENT_ENCODED_DEP_INFO_VERSION);

        write_usize(dst, self.files.len());
        for (ty, file, checksum_info) in self.files.iter() {
            match ty {
                DepInfoPathType::PackageRootRelative => dst.push(0),
                DepInfoPathType::BuildRootRelative => dst.push(1),
            }
            write_bytes(dst, paths::path2bytes(file)?);
            write_bool(dst, checksum_info.is_some());
            if let Some((len, checksum)) = checksum_info {
                write_u64(dst, *len);
                write_bytes(dst, checksum);
            }
        }

        write_usize(dst, self.env.len());
        for (key, val) in self.env.iter() {
            write_bytes(dst, key);
            match val {
                None => dst.push(0),
                Some(val) => {
                    dst.push(1);
                    write_bytes(dst, val);
                }
            }
        }
        return Ok(ret);

        /// See [`EncodedDepInfo`] for why a magic marker exists.
        ///
        /// There is an assumption that there is always at least a file.
        fn write_magic_marker(dst: &mut Vec<u8>) {
            write_usize(dst, 1);
            dst.push(u8::MAX);
        }

        fn write_bytes(dst: &mut Vec<u8>, val: impl AsRef<[u8]>) {
            let val = val.as_ref();
            write_usize(dst, val.len());
            dst.extend_from_slice(val);
        }

        fn write_usize(dst: &mut Vec<u8>, val: usize) {
            dst.extend(&u32::to_le_bytes(val as u32));
        }

        fn write_u64(dst: &mut Vec<u8>, val: u64) {
            dst.extend(&u64::to_le_bytes(val));
        }

        fn write_bool(dst: &mut Vec<u8>, val: bool) {
            dst.push(u8::from(val));
        }
    }
}

/// Parses the selected compiler's dep-info into Cargo's shared cache format.
///
/// This function parses `rustc_dep_info` using the selected producer's wire
/// reader to learn about the files a compilation depends on. This is then
/// re-serialized into the `cargo_dep_info` path in a Cargo-specific format.
///
/// The `pkg_root` argument here is the absolute path to the directory
/// containing the package manifest for this unit. The paths listed
/// in the rustc dep-info file may or may not be absolute but we'll want to
/// consider all of them relative to the `root` specified.
///
/// The `rustc_cwd` argument is the absolute path to the cwd of the compiler
/// when it was invoked.
///
/// If the `allow_package` argument is true, then package-relative paths are
/// included. If it is false, then package-relative paths are skipped and
/// ignored (typically used for registry or git dependencies where we assume
/// the source never changes, and we don't want the cost of running `stat` on
/// all those files). See the module-level docs for the note about
/// `-Zbinary-dep-depinfo` for more details on why this is done.
///
/// The serialized Cargo format will contain a list of files, all of which are
/// relative if they're under `root`. or absolute if they're elsewhere.
///
/// The `env_config` argument is a set of environment variables that are
/// defined in `[env]` table of the `config.toml`.
/// `format` selects the actual producer's wire reader. Both use the same cache
/// encoding, while Sioxc keeps disk aliases observable instead of canonicalizing them.
pub fn translate_dep_info(
    rustc_dep_info: &Path,
    cargo_dep_info: &Path,
    rustc_cwd: &Path,
    pkg_root: &Path,
    build_root: &Path,
    rustc_cmd: &ProcessBuilder,
    allow_package: bool,
    env_config: &Arc<HashMap<String, OsString>>,
    format: DepInfoFormat,
) -> CargoResult<()> {
    let is_sioxc = format != DepInfoFormat::Rustc;
    let depinfo = if is_sioxc {
        parse_sioxc_dep_info(rustc_dep_info)?
    } else {
        parse_rustc_dep_info(rustc_dep_info)?
    };
    if format == DepInfoFormat::SioxcNativeTest && !depinfo.files.values().any(Option::is_some) {
        bail!("Sioxc native test dep-info is missing compiler-reported link inputs");
    }

    let (build_root, pkg_root) = if is_sioxc {
        (
            std::path::absolute(build_root)?,
            std::path::absolute(pkg_root)?,
        )
    } else {
        (
            crate::util::try_canonicalize(build_root)?,
            crate::util::try_canonicalize(pkg_root)?,
        )
    };
    let mut on_disk_info = EncodedDepInfo::default();
    on_disk_info.env = depinfo.env;

    // This is a bit of a tricky statement, but here we're *removing* the
    // dependency on environment variables that were defined specifically for
    // the command itself. Environment variables returned by `get_envs` includes
    // environment variables like:
    //
    // * `OUT_DIR` if applicable
    // * env vars added by a build script, if any
    //
    // The general idea here is that the dep info file tells us what, when
    // changed, should cause us to rebuild the crate. These environment
    // variables are synthesized by Cargo and/or the build script, and the
    // intention is that their values are tracked elsewhere for whether the
    // crate needs to be rebuilt.
    //
    // For example a build script says when it needs to be rerun and otherwise
    // it's assumed to produce the same output, so we're guaranteed that env
    // vars defined by the build script will always be the same unless the build
    // script itself reruns, in which case the crate will rerun anyway.
    //
    // For things like `OUT_DIR` it's a bit sketchy for now. Most of the time
    // that's used for code generation but this is technically buggy where if
    // you write a binary that does `println!("{}", env!("OUT_DIR"))` we won't
    // recompile that if you move the target directory. Hopefully that's not too
    // bad of an issue for now...
    //
    // This also includes `CARGO` since if the code is explicitly wanting to
    // know that path, it should be rebuilt if it changes. The CARGO path is
    // not tracked elsewhere in the fingerprint.
    //
    // For cargo#13280, We trace env vars that are defined in the `[env]` config table.
    on_disk_info.env.retain(|(key, _)| {
        ManifestMetadata::should_track(key)
            || env_config.contains_key(key)
            || !rustc_cmd.get_envs().contains_key(key)
            || key == CARGO_ENV
    });

    let serialize_path = |file| {
        // Rust paths may be relative/remapped; Sioxc retains absolute disk aliases.
        let abs_file = rustc_cwd.join(file);
        // If canonicalization fails, just use the abs path. There is currently
        // a bug where --remap-path-prefix is affecting .d files, causing them
        // to point to non-existent paths.
        // Sioxc records disk aliases deliberately: retargeting a symlink must stay observable.
        let canon_file = if is_sioxc {
            abs_file.clone()
        } else {
            crate::util::try_canonicalize(&abs_file).unwrap_or_else(|_| abs_file.clone())
        };

        let parent_alias = is_sioxc
            && abs_file
                .components()
                .any(|part| part == std::path::Component::ParentDir);
        let (ty, path) = if parent_alias {
            // Lexically reducing `link/..` can change its filesystem meaning.
            (DepInfoPathType::BuildRootRelative, &*abs_file)
        } else if let Ok(stripped) = canon_file.strip_prefix(&build_root) {
            (DepInfoPathType::BuildRootRelative, stripped)
        } else if let Ok(stripped) = canon_file.strip_prefix(&pkg_root) {
            if !allow_package {
                return None;
            }
            (DepInfoPathType::PackageRootRelative, stripped)
        } else {
            // It's definitely not target root relative, but this is an absolute path (since it was
            // joined to rustc_cwd) and as such re-joining it later to the target root will have no
            // effect.
            (DepInfoPathType::BuildRootRelative, &*abs_file)
        };
        Some((ty, path.to_owned()))
    };

    for (file, checksum_info) in depinfo.files {
        let Some((path_type, path)) = serialize_path(file) else {
            continue;
        };
        on_disk_info.files.push((
            path_type,
            path,
            checksum_info.map(|(len, checksum)| (len, checksum.to_string())),
        ));
    }
    paths::write(cargo_dep_info, on_disk_info.serialize()?)?;
    Ok(())
}

/// Read Sioxc's Make rule and link-input roles; cache hashes are measured here, not compiler wire checksums.
pub fn parse_sioxc_dep_info(path: &Path) -> CargoResult<RustcDepInfo> {
    let contents = paths::read(path)?;
    parse_sioxc_contents(&contents)
        .map_err(|error| anyhow::anyhow!("invalid Sioxc dep-info {}: {error}", path.display()))
}

fn parse_sioxc_contents(contents: &str) -> CargoResult<RustcDepInfo> {
    let complete = contents
        .strip_suffix('\n')
        .ok_or_else(|| anyhow::anyhow!("missing complete rule line"))?;
    let mut lines = complete.split('\n');
    let line = lines.next().unwrap_or_default();
    if line.contains(['\n', '\r', '\t', '\0']) {
        bail!("expected one complete Sioxc dependency rule");
    }
    let (target, dependencies) = line
        .split_once(": ")
        .ok_or_else(|| anyhow::anyhow!("missing rule separator"))?;
    let target = decode_sioxc_paths(target, true)?;
    if target.len() != 1 {
        bail!("expected one dependency target");
    }
    let target = target[0].to_str().expect("decoded UTF-8 path");
    if target.contains('%') && target.contains(['*', '?', '[']) {
        bail!("unsupported literal-percent/wildcard target");
    }
    let dependencies = decode_sioxc_paths(dependencies, false)?;
    if dependencies.is_empty() {
        bail!("a Sioxc sidecar must contain its source input");
    }
    let mut info = RustcDepInfo {
        files: dependencies.into_iter().map(|path| (path, None)).collect(),
        env: Vec::new(),
    };
    for line in lines {
        let encoded = line
            .strip_prefix("# link-input: ")
            .ok_or_else(|| anyhow::anyhow!("unsupported Sioxc dependency record"))?;
        if encoded.contains(['\r', '\t', '\0']) {
            bail!("invalid native link-input path");
        }
        let paths = decode_sioxc_paths(encoded, false)?;
        anyhow::ensure!(paths.len() == 1, "expected one native link-input path");
        let path = &paths[0];
        let checksum = info
            .files
            .get_mut(path)
            .ok_or_else(|| anyhow::anyhow!("native link input is missing from dependency rule"))?;
        anyhow::ensure!(checksum.is_none(), "duplicate native link-input record");
        let metadata = std::fs::metadata(path)?;
        anyhow::ensure!(
            metadata.is_file(),
            "native link input is not a regular file"
        );
        let file = std::fs::File::open(path)?;
        *checksum = Some((
            metadata.len(),
            Checksum::compute(ChecksumAlgo::Sha256, file)?,
        ));
    }
    Ok(info)
}

fn decode_sioxc_paths(encoded: &str, target: bool) -> CargoResult<Vec<PathBuf>> {
    let mut paths = Vec::new();
    let mut word = String::new();
    let mut characters = encoded.chars().peekable();
    let quoted = |character| {
        matches!(character, ' ' | '#' | ':' | '*' | '?' | '[' | ';')
            || (character == '|' && !target)
            || (character == '%' && target)
    };
    while let Some(character) = characters.next() {
        match character {
            ' ' => {
                if !word.is_empty() {
                    paths.push(std::mem::take(&mut word));
                }
            }
            '$' => {
                if characters.next() != Some('$') {
                    bail!("unquoted dollar in dependency path");
                }
                word.push('$');
            }
            '=' => bail!("unsupported assignment syntax in dependency path"),
            '\\' => {
                let mut count = 1;
                while characters.peek() == Some(&'\\') {
                    characters.next();
                    count += 1;
                }
                match characters.peek().copied() {
                    Some(';') => {
                        if count % 4 != 3 {
                            bail!("invalid semicolon quoting");
                        }
                        word.extend(std::iter::repeat_n('\\', count / 4));
                        characters.next();
                        word.push(';');
                    }
                    Some(next) if quoted(next) => {
                        word.extend(std::iter::repeat_n('\\', count / 2));
                        if count % 2 == 1 {
                            characters.next();
                            word.push(next);
                        } else if next != ' ' {
                            bail!("unquoted special character after backslash run");
                        }
                    }
                    None => {
                        if count % 2 != 0 {
                            bail!("incomplete trailing backslash");
                        }
                        word.extend(std::iter::repeat_n('\\', count / 2));
                    }
                    _ => word.extend(std::iter::repeat_n('\\', count)),
                }
            }
            character if quoted(character) => {
                bail!("unquoted special character in dependency path")
            }
            _ => word.push(character),
        }
    }
    if !word.is_empty() {
        paths.push(word);
    }
    paths
        .into_iter()
        .map(|path| {
            let path = PathBuf::from(path);
            if !path.is_absolute() {
                bail!("Sioxc dependency paths must be absolute");
            }
            Ok(path)
        })
        .collect()
}

/// Parse the `.d` dep-info file generated by rustc.
pub fn parse_rustc_dep_info(rustc_dep_info: &Path) -> CargoResult<RustcDepInfo> {
    let contents = paths::read(rustc_dep_info)?;
    let mut ret = RustcDepInfo::default();
    let mut found_deps = false;

    for line in contents.lines() {
        if let Some(rest) = line.strip_prefix("# env-dep:") {
            let mut parts = rest.splitn(2, '=');
            let Some(env_var) = parts.next() else {
                continue;
            };
            let env_val = match parts.next() {
                Some(s) => Some(unescape_env(s)?),
                None => None,
            };
            ret.env.push((unescape_env(env_var)?, env_val));
        } else if let Some(pos) = line.find(": ") {
            if found_deps {
                continue;
            }
            found_deps = true;
            let mut deps = line[pos + 2..].split_whitespace();

            while let Some(s) = deps.next() {
                let mut file = s.to_string();
                while file.ends_with('\\') {
                    file.pop();
                    file.push(' ');
                    file.push_str(deps.next().ok_or_else(|| {
                        crate::util::internal("malformed dep-info format, trailing \\")
                    })?);
                }
                ret.files.entry(file.into()).or_default();
            }
        } else if let Some(rest) = line.strip_prefix("# checksum:") {
            let mut parts = rest.splitn(3, ' ');
            let Some(checksum) = parts.next().map(Checksum::from_str).transpose()? else {
                continue;
            };
            let Some(Ok(file_len)) = parts
                .next()
                .and_then(|s| s.strip_prefix("file_len:").map(|s| s.parse::<u64>()))
            else {
                continue;
            };
            let Some(path) = parts.next().map(PathBuf::from) else {
                continue;
            };

            ret.files.insert(path, Some((file_len, checksum)));
        }
    }
    return Ok(ret);

    // rustc tries to fit env var names and values all on a single line, which
    // means it needs to escape `\r` and `\n`. The escape syntax used is "\n"
    // which means that `\` also needs to be escaped.
    fn unescape_env(s: &str) -> CargoResult<String> {
        let mut ret = String::with_capacity(s.len());
        let mut chars = s.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                ret.push(c);
                continue;
            }
            match chars.next() {
                Some('\\') => ret.push('\\'),
                Some('n') => ret.push('\n'),
                Some('r') => ret.push('\r'),
                Some(c) => bail!("unknown escape character `{}`", c),
                None => bail!("unterminated escape character"),
            }
        }
        Ok(ret)
    }
}

/// Parses Cargo's internal [`EncodedDepInfo`] structure that was previously
/// serialized to disk.
///
/// Note that this is not rustc's `*.d` files.
///
/// Also note that rustc's `*.d` files are translated to Cargo-specific
/// `EncodedDepInfo` files after compilations have finished in
/// [`translate_dep_info`].
///
/// Returns `None` if the file is corrupt or couldn't be read from disk. This
/// indicates that the crate should likely be rebuilt.
pub fn parse_dep_info(
    pkg_root: &Path,
    build_root: &Path,
    dep_info: &Path,
) -> CargoResult<Option<RustcDepInfo>> {
    let Ok(data) = paths::read_bytes(dep_info) else {
        return Ok(None);
    };
    let Some(info) = EncodedDepInfo::parse(&data) else {
        tracing::warn!("failed to parse cargo's dep-info at {:?}", dep_info);
        return Ok(None);
    };
    let mut ret = RustcDepInfo::default();
    ret.env = info.env;
    ret.files
        .extend(info.files.into_iter().map(|(ty, path, checksum_info)| {
            (
                make_absolute_path(ty, pkg_root, build_root, path),
                checksum_info.and_then(|(file_len, checksum)| {
                    Checksum::from_str(&checksum).ok().map(|c| (file_len, c))
                }),
            )
        }));
    Ok(Some(ret))
}

fn make_absolute_path(
    ty: DepInfoPathType,
    pkg_root: &Path,
    build_root: &Path,
    path: PathBuf,
) -> PathBuf {
    match ty {
        DepInfoPathType::PackageRootRelative => pkg_root.join(path),
        // N.B. path might be absolute here in which case the join will have no effect
        DepInfoPathType::BuildRootRelative => build_root.join(path),
    }
}

/// Some algorithms are here to ensure compatibility with possible rustc outputs.
/// The presence of an algorithm here is not a suggestion that it's fit for use.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ChecksumAlgo {
    Sha256,
    Blake3,
}

impl ChecksumAlgo {
    fn hash_len(&self) -> usize {
        match self {
            ChecksumAlgo::Sha256 | ChecksumAlgo::Blake3 => 32,
        }
    }
}

impl FromStr for ChecksumAlgo {
    type Err = InvalidChecksum;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "sha256" => Ok(Self::Sha256),
            "blake3" => Ok(Self::Blake3),
            _ => Err(InvalidChecksum::InvalidChecksumAlgo),
        }
    }
}

impl fmt::Display for ChecksumAlgo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ChecksumAlgo::Sha256 => "sha256",
            ChecksumAlgo::Blake3 => "blake3",
        })
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Checksum {
    algo: ChecksumAlgo,
    /// If the algorithm uses fewer than 32 bytes, then the remaining bytes will be zero.
    value: [u8; 32],
}

impl Checksum {
    pub fn new(algo: ChecksumAlgo, value: [u8; 32]) -> Self {
        Self { algo, value }
    }

    pub fn compute(algo: ChecksumAlgo, contents: impl Read) -> Result<Self, io::Error> {
        // Buffer size is the recommended amount to fully leverage SIMD instructions on AVX-512 as per
        // blake3 documentation.
        let mut buf = vec![0; 16 * 1024];
        let mut ret = Self {
            algo,
            value: [0; 32],
        };
        let len = algo.hash_len();
        let value = &mut ret.value[..len];

        fn digest<T>(
            mut hasher: T,
            mut update: impl FnMut(&mut T, &[u8]),
            finish: impl FnOnce(T, &mut [u8]),
            mut contents: impl Read,
            buf: &mut [u8],
            value: &mut [u8],
        ) -> Result<(), io::Error> {
            loop {
                let bytes_read = contents.read(buf)?;
                if bytes_read == 0 {
                    break;
                }
                update(&mut hasher, &buf[0..bytes_read]);
            }
            finish(hasher, value);
            Ok(())
        }

        match algo {
            ChecksumAlgo::Sha256 => {
                digest(
                    Sha256::new(),
                    |h, b| {
                        h.update(b);
                    },
                    |mut h, out| out.copy_from_slice(&h.finish()),
                    contents,
                    &mut buf,
                    value,
                )?;
            }
            ChecksumAlgo::Blake3 => {
                digest(
                    blake3::Hasher::new(),
                    |h, b| {
                        h.update(b);
                    },
                    |h, out| out.copy_from_slice(h.finalize().as_bytes()),
                    contents,
                    &mut buf,
                    value,
                )?;
            }
        }
        Ok(ret)
    }

    pub fn algo(&self) -> ChecksumAlgo {
        self.algo
    }

    pub fn value(&self) -> &[u8; 32] {
        &self.value
    }
}

impl FromStr for Checksum {
    type Err = InvalidChecksum;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut parts = s.split('=');
        let Some(algo) = parts.next().map(ChecksumAlgo::from_str).transpose()? else {
            return Err(InvalidChecksum::InvalidFormat);
        };
        let Some(checksum) = parts.next() else {
            return Err(InvalidChecksum::InvalidFormat);
        };
        let mut value = [0; 32];
        if hex::decode_to_slice(checksum, &mut value[0..algo.hash_len()]).is_err() {
            return Err(InvalidChecksum::InvalidChecksum(algo));
        }
        Ok(Self { algo, value })
    }
}

impl fmt::Display for Checksum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut checksum = [0; 64];
        let hash_len = self.algo.hash_len();
        hex::encode_to_slice(&self.value[0..hash_len], &mut checksum[0..(hash_len * 2)])
            .map_err(|_| fmt::Error)?;
        write!(
            f,
            "{}={}",
            self.algo,
            str::from_utf8(&checksum[0..(hash_len * 2)]).unwrap_or_default()
        )
    }
}

#[derive(Debug, thiserror::Error)]
pub enum InvalidChecksum {
    #[error("algorithm portion incorrect, expected `sha256`, or `blake3`")]
    InvalidChecksumAlgo,
    #[error("expected {} hexadecimal digits in checksum portion", .0.hash_len() * 2)]
    InvalidChecksum(ChecksumAlgo),
    #[error("expected a string with format \"algorithm=hex_checksum\"")]
    InvalidFormat,
}

#[cfg(test)]
mod encoded_dep_info {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn sioxc_link_roles_capture_real_cache_hashes_and_reject_ambiguous_records() {
        let root = tempfile::tempdir().unwrap();
        let library = root.path().join("library space$.so");
        std::fs::write(&library, b"actual input bytes").unwrap();
        let encoded = library
            .to_str()
            .unwrap()
            .replace('$', "$$")
            .replace(' ', "\\ ");
        let rule = format!("/out.test: /source.siox {encoded}\n");
        let record = format!("# link-input: {encoded}\n");
        let info = parse_sioxc_contents(&format!("{rule}{record}")).unwrap();
        assert!(info.files[Path::new("/source.siox")].is_none());
        let (length, checksum) = info.files[&library].unwrap();
        assert_eq!(length, 18);
        assert_eq!(
            checksum,
            Checksum::compute(ChecksumAlgo::Sha256, &b"actual input bytes"[..]).unwrap()
        );
        for malformed in [
            format!("{rule}{record}{record}"),
            format!("/out.test: /source.siox\n{record}"),
            format!("{rule}# unknown: {encoded}\n"),
            format!("{rule}# link-input: {encoded} /other\n"),
        ] {
            assert!(parse_sioxc_contents(&malformed).is_err());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn native_test_translation_requires_link_records_without_replacing_old_cache() {
        let root = tempfile::tempdir().unwrap();
        let raw = root.path().join("unit.d");
        let encoded = root.path().join("unit.inputs");
        std::fs::write(&raw, "/out.test: /source.siox\n").unwrap();
        std::fs::write(&encoded, "old cache").unwrap();
        let result = translate_dep_info(
            &raw,
            &encoded,
            root.path(),
            root.path(),
            root.path(),
            &ProcessBuilder::new("unused"),
            true,
            &Arc::default(),
            DepInfoFormat::SioxcNativeTest,
        );
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("missing compiler-reported link inputs")
        );
        assert_eq!(std::fs::read_to_string(encoded).unwrap(), "old cache");
    }

    #[test]
    fn sioxc_reader_rejects_incomplete_or_ambiguous_dependency_rules() {
        for malformed in [
            "",
            "/out.o: /input.siox",
            "/out.o:\n",
            "/out.o: \n",
            "/out.o: relative.siox\n",
            "relative.o: /input.siox\n",
            "/a.o /b.o: /input.siox\n",
            "/out.o: /input.siox\nextra\n",
            "/out.o: /unterminated\\\n",
            "/out.o: /bad$var\n",
            "/out.o: /bad#name\n",
            "/out.o: /bad\\;name\n",
            "/out.o: /bad=name\n",
            "/out.o: /bad\tname\n",
            "/out.o: /bad\0name\n",
            "/out.o: /bad\\\\#name\n",
        ] {
            assert!(parse_sioxc_contents(malformed).is_err(), "{malformed:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn sioxc_reader_decodes_only_the_compilers_literal_make_path_contract() {
        let info = parse_sioxc_contents(
            "/out\\ file\\%.o: /src/a\\ file\\#cash$$colon\\:x\\.siox /src/glob\\[ab]\\*\\?percent%pipe\\|semi\\\\\\;.siox /src/slash\\\\\\ space.siox /src/quoted\\\\\\\\\\\\\\;semi.siox\n",
        ).unwrap();
        let expected: Vec<PathBuf> = [
            "/src/a file#cash$colon:x\\.siox",
            "/src/glob[ab]*?percent%pipe|semi;.siox",
            "/src/slash\\ space.siox",
            "/src/quoted\\;semi.siox",
        ]
        .into_iter()
        .map(PathBuf::from)
        .collect();
        assert_eq!(info.files.len(), expected.len());
        assert!(expected.iter().all(|path| info.files.contains_key(path)));
        assert!(info.env.is_empty());
        assert!(info.files.values().all(Option::is_none));
    }

    #[track_caller]
    fn gen_test(checksum: bool) {
        let checksum = checksum.then_some((768, "c01efc669f09508b55eced32d3c88702578a7c3e".into()));
        let lib_rs = (
            DepInfoPathType::BuildRootRelative,
            PathBuf::from("src/lib.rs"),
            checksum.clone(),
        );

        let depinfo = EncodedDepInfo {
            files: vec![lib_rs.clone()],
            env: Vec::new(),
        };
        let data = depinfo.serialize().unwrap();
        assert_eq!(EncodedDepInfo::parse(&data).unwrap(), depinfo);

        let mod_rs = (
            DepInfoPathType::BuildRootRelative,
            PathBuf::from("src/mod.rs"),
            checksum.clone(),
        );
        let depinfo = EncodedDepInfo {
            files: vec![lib_rs.clone(), mod_rs.clone()],
            env: Vec::new(),
        };
        let data = depinfo.serialize().unwrap();
        assert_eq!(EncodedDepInfo::parse(&data).unwrap(), depinfo);

        let depinfo = EncodedDepInfo {
            files: vec![lib_rs, mod_rs],
            env: vec![
                ("Gimli".into(), Some("Legolas".into())),
                ("Beren".into(), Some("Lúthien".into())),
            ],
        };
        let data = depinfo.serialize().unwrap();
        assert_eq!(EncodedDepInfo::parse(&data).unwrap(), depinfo);
    }

    #[test]
    fn round_trip() {
        gen_test(false);
    }

    #[test]
    fn round_trip_with_checksums() {
        gen_test(true);
    }

    #[test]
    fn path_type_is_u8_max() {
        #[rustfmt::skip]
        let data = [
            0x01, 0x00, 0x00, 0x00, 0xff,       // magic marker
            CURRENT_ENCODED_DEP_INFO_VERSION,   // version
            0x01, 0x00, 0x00, 0x00,             // # of files
            0x00,                               // path type
            0x04, 0x00, 0x00, 0x00,             // len of path
            0x72, 0x75, 0x73, 0x74,             // path bytes ("rust")
            0x00,                               // cksum exists?
            0x00, 0x00, 0x00, 0x00,             // # of env vars
        ];
        // The current cargo doesn't recognize the magic marker.
        assert_eq!(
            EncodedDepInfo::parse(&data).unwrap(),
            EncodedDepInfo {
                files: vec![(DepInfoPathType::PackageRootRelative, "rust".into(), None)],
                env: Vec::new(),
            }
        );
    }

    #[test]
    fn parse_v0_fingerprint_dep_info() {
        #[rustfmt::skip]
        let data = [
            0x01, 0x00, 0x00, 0x00, // # of files
            0x00,                   // path type
            0x04, 0x00, 0x00, 0x00, // len of path
            0x72, 0x75, 0x73, 0x74, // path bytes: "rust"
            0x00, 0x00, 0x00, 0x00, // # of env vars
        ];
        // Cargo can't recognize v0 after `-Zchecksum-freshess` added.
        assert!(EncodedDepInfo::parse(&data).is_none());
    }
}
