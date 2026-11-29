//! Signature recovery for intrinsics whose definitions ship only inside the compiler.
//!
//! The LLVM verifier in `metal-as` checks every call of a known intrinsic against its definition
//! and reports the first mismatch: "incorrect return type", "incorrect argument type", or, when the
//! types so far match but parameters are missing, "Callsite was not defined with variable
//! arguments". So the return type and then each parameter can be found one at a time by trying
//! candidate types and keeping the first one the verifier accepts. A slot that accepts several
//! candidates is overloaded.

use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::LazyLock,
    thread,
    time::{Duration, Instant},
};

use regex::Regex;

use super::Error;

const TRIPLE: &str = "target triple = \"air64_v29-apple-macosx27.0.0\"";
const SCALARS: [&str; 9] = ["i1", "i8", "i16", "i32", "i64", "half", "bfloat", "float", "double"];
const MAX_ARGUMENTS: usize = 16;
/// Overloaded slots that accept at most this many candidates print them all; wider ones print `any`.
const OVERLOAD_LISTED: usize = 6;
const POLL_INTERVAL: Duration = Duration::from_millis(5);
const WRONG_RETURN: &str = "Intrinsic has incorrect return type!";
const WRONG_ARGUMENT: &str = "Intrinsic has incorrect argument type!";
const MISSING_ARGUMENTS: &str = "Callsite was not defined with variable arguments!";
/// Reported on the declaration when an `immarg` parameter lies beyond the declared ones; the call
/// site then reports the type check.
const BEYOND_LAST_PARAMETER: &str = "Attribute after last parameter!";

static NAMED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"@(llvm\.[\w.]+)").expect("valid name pattern"));
static DECLARATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^declare (.+?) @(llvm\.[\w.]+)\((.*)\)(?: #(\d+))?$").expect("valid declaration pattern")
});
static ATTRIBUTES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^attributes #(\d+) = \{ (.*) \}$").expect("valid attributes pattern"));

/// A return or parameter slot: the first accepted candidate is used to probe later slots.
pub struct Slot {
    ty: String,
    accepted: Vec<String>,
}

#[derive(Default)]
pub struct Signature {
    name: String,
    result: Option<Slot>,
    parameters: Vec<Slot>,
    complete: bool,
    note: Option<String>,
    immarg: Vec<bool>,
    attributes: String,
}

impl Signature {
    fn prototype(&self) -> Prototype {
        Prototype {
            result: self.result.as_ref().map_or_else(String::new, |slot| slot.ty.clone()),
            parameters: self.parameters.iter().map(|slot| slot.ty.clone()).collect(),
        }
    }

    /// Slot 0 is the result, slot `n` is parameter `n - 1`.
    fn slot_mut(
        &mut self,
        position: usize,
    ) -> Option<&mut Slot> {
        match position {
            0 => self.result.as_mut(),
            _ => self.parameters.get_mut(position - 1),
        }
    }

    pub fn render(&self) -> String {
        let slot = |slot: &Slot| match slot.accepted.len() {
            1 => slot.ty.clone(),
            2..=OVERLOAD_LISTED => format!("{{{}}}", slot.accepted.join(" | ")),
            _ => "any".to_owned(),
        };
        let result = self.result.as_ref().map_or("?".to_owned(), slot);
        let parameters: Vec<String> = self
            .parameters
            .iter()
            .enumerate()
            .map(|(index, parameter)| {
                let immarg = if self.immarg.get(index).copied().unwrap_or(false) {
                    " immarg"
                } else {
                    ""
                };
                format!("{}{immarg}", slot(parameter))
            })
            .collect();
        let mut line = format!("declare {result} @{}({})", self.name, parameters.join(", "));
        if !self.attributes.is_empty() {
            line.push_str(&format!("  ; {}", self.attributes));
        }
        if !self.complete {
            line.push_str(&format!("  ; unsolved: {}", self.note.as_deref().unwrap_or("more parameters follow")));
        }
        line
    }
}

struct Prototype {
    result: String,
    parameters: Vec<String>,
}

#[derive(Default)]
struct Checked {
    messages: HashMap<String, Vec<String>>,
    hung: Vec<String>,
}

enum Outcome {
    Verified(PathBuf),
    Rejected(HashMap<String, Vec<String>>),
    Unparsable,
    Hung,
}

enum Verdict {
    Mismatch,
    Incomplete,
    Complete,
    Other(String),
}

pub struct SignatureOracle {
    assembler: PathBuf,
    disassembler: PathBuf,
    staging: PathBuf,
    timeout: Duration,
    runs: usize,
}

impl SignatureOracle {
    pub fn new(
        assembler: PathBuf,
        disassembler: PathBuf,
        staging: PathBuf,
        timeout: Duration,
    ) -> Self {
        Self {
            assembler,
            disassembler,
            staging,
            timeout,
            runs: 0,
        }
    }

    pub fn solve(
        &mut self,
        names: &[String],
    ) -> Result<Vec<Signature>, Error> {
        let vectors = SCALARS[..8]
            .iter()
            .flat_map(|scalar| [1, 2, 3, 4, 8, 16, 32].into_iter().map(move |lanes| format!("<{lanes} x {scalar}>")));
        let pointers = ["i8", "i16", "i32", "float", "half"]
            .into_iter()
            .flat_map(|pointee| (1..=3).map(move |space| format!("{pointee} addrspace({space})*")))
            .chain(["i8*".to_owned()]);
        let scalars = SCALARS.iter().map(|scalar| scalar.to_string());
        let values: Vec<String> = scalars.chain(vectors).chain(pointers).collect();
        let results: Vec<String> = ["void".to_owned()].into_iter().chain(values.iter().cloned()).collect();
        let parameters: Vec<String> = values.into_iter().chain(["metadata".to_owned()]).collect();

        let mut signatures: Vec<Signature> = names
            .iter()
            .map(|name| Signature {
                name: name.clone(),
                ..Signature::default()
            })
            .collect();
        let all: Vec<usize> = (0..signatures.len()).collect();
        let hits = self.sweep(&mut signatures, &all, &results, |_, ty| Prototype {
            result: ty.to_owned(),
            parameters: Vec::new(),
        })?;
        for (index, hits) in hits {
            let signature = &mut signatures[index];
            match accept(hits, signature) {
                Some(slot) => signature.result = Some(slot),
                None => signature.note = Some("return type outside the candidate set".to_owned()),
            }
        }
        for position in 0..MAX_ARGUMENTS {
            let pending: Vec<usize> = (0..signatures.len())
                .filter(|&index| {
                    let signature = &signatures[index];
                    signature.result.is_some() && !signature.complete && signature.note.is_none()
                })
                .collect();
            if pending.is_empty() {
                break;
            }
            eprintln!("parameter {position}: {} intrinsics left", pending.len());
            let hits = self.sweep(&mut signatures, &pending, &parameters, |signature, ty| {
                let mut prototype = signature.prototype();
                prototype.parameters.push(ty.to_owned());
                prototype
            })?;
            for (index, hits) in hits {
                let signature = &mut signatures[index];
                match accept(hits, signature) {
                    Some(slot) => signature.parameters.push(slot),
                    None => signature.note = Some(format!("parameter {position} outside the candidate set")),
                }
            }
        }
        self.refine(&mut signatures, &results, &parameters)?;
        self.annotate(&mut signatures)?;
        Ok(signatures)
    }

    /// Retries every overloaded slot of a complete signature with the other slots fixed: probed
    /// before the parameter count was known, a slot can accept types that the full call rejects.
    fn refine(
        &mut self,
        signatures: &mut [Signature],
        results: &[String],
        parameters: &[String],
    ) -> Result<(), Error> {
        let longest = signatures.iter().map(|signature| signature.parameters.len()).max().unwrap_or(0);
        for position in 0..=longest {
            let pending: Vec<usize> = (0..signatures.len())
                .filter(|&index| {
                    let signature = &mut signatures[index];
                    signature.complete && signature.slot_mut(position).is_some_and(|slot| slot.accepted.len() > 1)
                })
                .collect();
            if pending.is_empty() {
                continue;
            }
            let pool = if position == 0 {
                results
            } else {
                parameters
            };
            let hits = self.sweep(signatures, &pending, pool, |signature, ty| {
                let mut prototype = signature.prototype();
                match position {
                    0 => prototype.result = ty.to_owned(),
                    _ => prototype.parameters[position - 1] = ty.to_owned(),
                }
                prototype
            })?;
            for (index, hits) in hits {
                let accepted: Vec<String> = hits
                    .into_iter()
                    .filter(|(_, verdict)| matches!(verdict, Verdict::Complete))
                    .map(|(ty, _)| ty)
                    .collect();
                if let (Some(first), Some(slot)) = (accepted.first(), signatures[index].slot_mut(position)) {
                    slot.ty = first.clone();
                    slot.accepted = accepted;
                }
            }
        }
        Ok(())
    }

    /// Tries every candidate for the next slot of each pending intrinsic in one assembler run per
    /// candidate, and returns the accepted candidates with the verifier's verdict.
    fn sweep(
        &mut self,
        signatures: &mut [Signature],
        pending: &[usize],
        candidates: &[String],
        prototype: impl Fn(&Signature, &str) -> Prototype,
    ) -> Result<BTreeMap<usize, Vec<(String, Verdict)>>, Error> {
        let mut hits: BTreeMap<usize, Vec<(String, Verdict)>> =
            pending.iter().map(|&index| (index, Vec::new())).collect();
        for candidate in candidates {
            let live: Vec<usize> = pending.iter().copied().filter(|&index| signatures[index].note.is_none()).collect();
            if live.is_empty() {
                break;
            }
            let batch: Vec<(String, Prototype)> = live
                .iter()
                .map(|&index| (signatures[index].name.clone(), prototype(&signatures[index], candidate)))
                .collect();
            let checked = self.check(&batch)?;
            for (&index, (name, _)) in live.iter().zip(&batch) {
                if checked.hung.contains(name) {
                    signatures[index].note = Some(format!("metal-as hangs with the {candidate} candidate"));
                    continue;
                }
                let verdict = verdict(checked.messages.get(name).map(Vec::as_slice).unwrap_or_default());
                if !matches!(verdict, Verdict::Mismatch) {
                    hits.entry(index).or_default().push((candidate.clone(), verdict));
                }
            }
        }
        hits.retain(|&index, _| signatures[index].note.is_none());
        Ok(hits)
    }

    /// Verifier messages of a batch; intrinsics that hang the assembler are bisected out.
    fn check(
        &mut self,
        batch: &[(String, Prototype)],
    ) -> Result<Checked, Error> {
        match self.assemble(batch)? {
            Outcome::Verified(bitcode) => {
                remove(&bitcode)?;
                Ok(Checked::default())
            },
            Outcome::Rejected(messages) => Ok(Checked {
                messages,
                hung: Vec::new(),
            }),
            Outcome::Unparsable => Ok(Checked {
                messages: batch.iter().map(|(name, _)| (name.clone(), vec![WRONG_ARGUMENT.to_owned()])).collect(),
                hung: Vec::new(),
            }),
            Outcome::Hung if batch.len() == 1 => Ok(Checked {
                messages: HashMap::new(),
                hung: vec![batch[0].0.clone()],
            }),
            Outcome::Hung => {
                let (left, right) = batch.split_at(batch.len() / 2);
                let mut checked = self.check(left)?;
                let right = self.check(right)?;
                checked.messages.extend(right.messages);
                checked.hung.extend(right.hung);
                Ok(checked)
            },
        }
    }

    fn assemble(
        &mut self,
        batch: &[(String, Prototype)],
    ) -> Result<Outcome, Error> {
        let mut source = format!("{TRIPLE}\n");
        for (index, (name, prototype)) in batch.iter().enumerate() {
            let arguments: Vec<String> = prototype.parameters.iter().map(|ty| constant(ty)).collect();
            let call = format!("call {} @{name}({})", prototype.result, arguments.join(", "));
            let call = if prototype.result == "void" {
                call
            } else {
                format!("%result = {call}")
            };
            source.push_str(&format!(
                "declare {} @{name}({})\ndefine void @probe{index}() {{\n  {call}\n  ret void\n}}\n",
                prototype.result,
                prototype.parameters.join(", ")
            ));
        }
        self.runs += 1;
        let input = self.staging.join(format!("probe-{}.ll", self.runs));
        let output = input.with_extension("bc");
        let log = input.with_extension("log");
        fs::write(&input, source).map_err(|source| Error::Write {
            path: input.clone(),
            source,
        })?;
        let stderr = File::create(&log).map_err(|source| Error::Write {
            path: log.clone(),
            source,
        })?;
        let spawn = |source| Error::Spawn {
            program: self.assembler.display().to_string(),
            source,
        };
        let mut child = Command::new(&self.assembler)
            .arg(&input)
            .arg("-o")
            .arg(&output)
            .stdout(Stdio::null())
            .stderr(stderr)
            .spawn()
            .map_err(spawn)?;
        let started = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().map_err(spawn)? {
                break Some(status);
            }
            if started.elapsed() > self.timeout {
                child.kill().map_err(spawn)?;
                child.wait().map_err(spawn)?;
                break None;
            }
            thread::sleep(POLL_INTERVAL);
        };
        let messages = fs::read_to_string(&log).map_err(|source| Error::Read {
            path: log.clone(),
            source,
        })?;
        remove(&input)?;
        remove(&log)?;
        let Some(status) = status else {
            return Ok(Outcome::Hung);
        };
        if status.success() {
            return Ok(Outcome::Verified(output));
        }
        if !messages.contains("does not verify") {
            return Ok(Outcome::Unparsable);
        }
        let mut grouped: HashMap<String, Vec<String>> = HashMap::new();
        let mut current = None;
        for line in messages.lines().skip(1) {
            match NAMED.captures(line) {
                Some(name) => {
                    if let Some(message) = &current {
                        grouped.entry(name[1].to_owned()).or_default().push(String::clone(message));
                    }
                },
                None if !line.trim().is_empty() && !line.starts_with(' ') => current = Some(line.trim().to_owned()),
                None => {},
            }
        }
        Ok(Outcome::Rejected(grouped))
    }

    /// Marks `immarg` parameters and attributes from the declarations the assembler writes back.
    fn annotate(
        &mut self,
        signatures: &mut [Signature],
    ) -> Result<(), Error> {
        let complete: Vec<(String, Prototype)> = signatures
            .iter()
            .filter(|signature| signature.complete)
            .map(|signature| (signature.name.clone(), signature.prototype()))
            .collect();
        if complete.is_empty() {
            return Ok(());
        }
        let Outcome::Verified(bitcode) = self.assemble(&complete)? else {
            return Ok(());
        };
        let output =
            Command::new(&self.disassembler).arg("-d").arg(&bitcode).output().map_err(|source| Error::Spawn {
                program: self.disassembler.display().to_string(),
                source,
            })?;
        if !output.status.success() {
            return Err(Error::Disassembly {
                path: bitcode,
                stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            });
        }
        remove(&bitcode)?;
        let text = String::from_utf8_lossy(&output.stdout);
        let attributes: HashMap<&str, &str> = ATTRIBUTES
            .captures_iter(&text)
            .map(|groups| (groups.get(1).map_or("", |m| m.as_str()), groups.get(2).map_or("", |m| m.as_str())))
            .collect();
        for line in text.lines() {
            let Some(groups) = DECLARATION.captures(line) else {
                continue;
            };
            let Some(signature) = signatures.iter_mut().find(|signature| signature.name == groups[2]) else {
                continue;
            };
            signature.immarg = groups[3].split(", ").map(|parameter| parameter.ends_with(" immarg")).collect();
            if let Some(group) = groups.get(4) {
                signature.attributes = attributes.get(group.as_str()).copied().unwrap_or_default().to_owned();
            }
        }
        Ok(())
    }
}

/// Keeps the first accepted candidate; several accepted candidates mean the slot is overloaded.
fn accept(
    hits: Vec<(String, Verdict)>,
    signature: &mut Signature,
) -> Option<Slot> {
    let accepted = hits.iter().map(|(ty, _)| ty.clone()).collect();
    let (ty, verdict) = hits.into_iter().next()?;
    match verdict {
        Verdict::Complete => signature.complete = true,
        Verdict::Incomplete => {},
        Verdict::Other(message) => signature.note = Some(message),
        Verdict::Mismatch => unreachable!("mismatching candidates are not hits"),
    }
    Some(Slot {
        ty,
        accepted,
    })
}

fn verdict(messages: &[String]) -> Verdict {
    if messages.iter().any(|message| message == WRONG_RETURN || message == WRONG_ARGUMENT) {
        return Verdict::Mismatch;
    }
    if messages.iter().any(|message| message == MISSING_ARGUMENTS) {
        return Verdict::Incomplete;
    }
    match messages.iter().find(|message| *message != BEYOND_LAST_PARAMETER) {
        Some(message) => Verdict::Other(message.clone()),
        None if messages.is_empty() => Verdict::Complete,
        None => Verdict::Incomplete,
    }
}

fn constant(ty: &str) -> String {
    match ty {
        "metadata" => "metadata !{}".to_owned(),
        "half" | "bfloat" | "float" | "double" => format!("{ty} 0.0"),
        _ if ty.ends_with('*') => format!("{ty} null"),
        _ if ty.starts_with('<') => format!("{ty} zeroinitializer"),
        _ => format!("{ty} 0"),
    }
}

fn remove(path: &Path) -> Result<(), Error> {
    fs::remove_file(path).map_err(|source| Error::Write {
        path: path.to_owned(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::{BEYOND_LAST_PARAMETER, MISSING_ARGUMENTS, Verdict, WRONG_ARGUMENT, constant, verdict};

    fn messages(texts: &[&str]) -> Vec<String> {
        texts.iter().map(|text| (*text).to_owned()).collect()
    }

    #[test]
    fn a_type_mismatch_outranks_the_parameter_count() {
        assert!(matches!(verdict(&messages(&[BEYOND_LAST_PARAMETER, WRONG_ARGUMENT])), Verdict::Mismatch));
        assert!(matches!(verdict(&messages(&[BEYOND_LAST_PARAMETER, MISSING_ARGUMENTS])), Verdict::Incomplete));
        assert!(matches!(verdict(&messages(&[BEYOND_LAST_PARAMETER])), Verdict::Incomplete));
        assert!(matches!(verdict(&[]), Verdict::Complete));
        assert!(matches!(verdict(&messages(&["immarg operand has non-immediate parameter"])), Verdict::Other(_)));
    }

    #[test]
    fn constants_match_their_types() {
        assert_eq!(constant("<8 x i32>"), "<8 x i32> zeroinitializer");
        assert_eq!(constant("i8 addrspace(1)*"), "i8 addrspace(1)* null");
        assert_eq!(constant("bfloat"), "bfloat 0.0");
        assert_eq!(constant("i16"), "i16 0");
    }
}
