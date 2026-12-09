use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::LazyLock,
};

use regex::Regex;
use serde::Serialize;

static DEFINITION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^define\b[^@]*@("(?:[^"\\]|\\.)*"|[-\w.$]+)"#).expect("valid definition pattern"));
static CALL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?:^|\s)call\b[^@]*@("(?:[^"\\]|\\.)*"|[-\w.$]+)"#).expect("valid call pattern"));

#[derive(Default)]
pub struct IrFunction {
    pub name: String,
    pub instructions: usize,
    pub calls: Vec<(String, usize)>,
}

impl IrFunction {
    pub fn add_call(
        &mut self,
        callee: &str,
    ) {
        match self.calls.iter_mut().find(|(name, _)| name == callee) {
            Some((_, count)) => *count += 1,
            None => self.calls.push((callee.to_owned(), 1)),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CallNode {
    pub callee: String,
    pub call_sites: usize,
    pub defined_instructions: Option<usize>,
    pub recursive: bool,
    pub children: Vec<CallNode>,
}

#[derive(Default)]
pub struct IrModule {
    functions: Vec<IrFunction>,
    index: HashMap<String, usize>,
}

impl IrModule {
    pub fn parse(text: &str) -> Self {
        let mut module = Self::default();
        let mut current: Option<IrFunction> = None;
        for line in text.lines() {
            if let Some(definition) = DEFINITION.captures(line) {
                current = Some(IrFunction {
                    name: definition[1].trim_matches('"').to_owned(),
                    ..IrFunction::default()
                });
                continue;
            }
            let Some(function) = current.as_mut() else {
                continue;
            };
            if line.starts_with('}') {
                if let Some(function) = current.take()
                    && !module.index.contains_key(&function.name)
                {
                    module.index.insert(function.name.clone(), module.functions.len());
                    module.functions.push(function);
                }
                continue;
            }
            let body = line.trim();
            if body.is_empty()
                || body.starts_with(';')
                || body.split_whitespace().next().is_some_and(|word| word.ends_with(':'))
            {
                continue;
            }
            function.instructions += 1;
            if let Some(call) = CALL.captures(body) {
                function.add_call(call[1].trim_matches('"'));
            }
        }
        module
    }

    pub fn functions(&self) -> &[IrFunction] {
        &self.functions
    }

    pub fn get(
        &self,
        name: &str,
    ) -> Option<&IrFunction> {
        self.index.get(name).map(|&index| &self.functions[index])
    }

    pub fn unresolved(
        &self,
        roots: &[&str],
        depth: usize,
    ) -> BTreeSet<String> {
        let mut frontier: Vec<(&str, usize)> = roots.iter().map(|&root| (root, depth)).collect();
        let mut seen = HashSet::new();
        let mut missing = BTreeSet::new();
        while let Some((name, remaining)) = frontier.pop() {
            let Some(function) = self.get(name).filter(|_| seen.insert(name)) else {
                continue;
            };
            for (callee, _) in function.calls.iter().filter(|(callee, _)| !is_intrinsic(callee)) {
                match self.get(callee) {
                    Some(_) if remaining > 0 => frontier.push((callee, remaining - 1)),
                    None if remaining > 0 => {
                        missing.insert(callee.clone());
                    },
                    _ => {},
                }
            }
        }
        missing
    }

    pub fn collect_calls(
        &self,
        name: &str,
        weight: usize,
        depth: usize,
        stack: &mut Vec<String>,
        intrinsics: &mut HashMap<String, usize>,
    ) -> Vec<CallNode> {
        let Some(function) = self.get(name) else {
            return Vec::new();
        };
        let mut nodes = Vec::with_capacity(function.calls.len());
        stack.push(name.to_owned());
        for (callee, count) in &function.calls {
            if is_counted(callee) {
                *intrinsics.entry(callee.clone()).or_default() += count * weight;
            }
            let (defined_instructions, recursive, children) = match self.get(callee) {
                Some(child) if depth > 0 && !stack.contains(callee) => {
                    let children = self.collect_calls(callee, weight * count, depth - 1, stack, intrinsics);
                    (Some(child.instructions), false, children)
                },
                Some(child) => (Some(child.instructions), stack.contains(callee), Vec::new()),
                None => (None, false, Vec::new()),
            };
            nodes.push(CallNode {
                callee: callee.clone(),
                call_sites: *count,
                defined_instructions,
                recursive,
                children,
            });
        }
        stack.pop();
        nodes
    }
}

pub fn print_call_nodes(
    nodes: &[CallNode],
    level: usize,
) {
    let prefix = " ".repeat(2 + 7 * level);
    for node in nodes {
        match (node.defined_instructions, node.children.is_empty()) {
            (Some(instructions), false) => {
                println!("{prefix}{:>5}x {} ({instructions} instructions)", node.call_sites, node.callee);
                print_call_nodes(&node.children, level + 1);
            },
            (Some(instructions), true) => {
                println!("{prefix}{:>5}x {} (defined, {instructions} instructions)", node.call_sites, node.callee);
            },
            (None, _) => {
                println!("{prefix}{:>5}x {}", node.call_sites, node.callee);
            },
        }
    }
}

/// Metal intrinsics and the private `llvm.agx*` ones that runtime libraries call directly.
pub fn is_counted(name: &str) -> bool {
    name.starts_with("air.") || name.starts_with("llvm.agx")
}

fn is_intrinsic(name: &str) -> bool {
    name.starts_with("air.") || name.starts_with("llvm.")
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use crate::air_module::IrModule;

    const IR: &str = r#"
define internal fastcc void @"helper.1"(<8 x i8> %0) #1 {
  %2 = tail call <8 x i32> @air.simdgroup_matrix_16x16x16_widening_multiply_accumulate.s.s.v8i32.v8i8.v8i8.v8i32(<8 x i8> %0)
  %3 = tail call <8 x i32> @air.simdgroup_matrix_16x16x16_widening_multiply_accumulate.s.s.v8i32.v8i8.v8i8.v8i32(<8 x i8> %0)
  ret void
}

; Function Attrs: convergent
define void @kernel(i8 addrspace(1)* %0) local_unnamed_addr #0 {
  br label %2

2:                                                ; preds = %1
  call fastcc void @"helper.1"(<8 x i8> zeroinitializer)
  call fastcc void @"helper.1"(<8 x i8> zeroinitializer)
  call void @air.wg.barrier(i32 2, i32 1)
  %4 = call <4 x i32> @llvm.agx3.load.with.cachectl.global.v4i32.p1v4i32(<4 x i32> addrspace(1)* null, i16 3)
  ret void
}
"#;

    #[test]
    fn parses_definitions_and_calls() {
        let module = IrModule::parse(IR);
        assert_eq!(module.functions().len(), 2);
        let kernel = module.get("kernel").expect("kernel is defined");
        assert_eq!(kernel.instructions, 6);
        assert_eq!(
            kernel.calls,
            [
                ("helper.1".to_owned(), 2),
                ("air.wg.barrier".to_owned(), 1),
                ("llvm.agx3.load.with.cachectl.global.v4i32.p1v4i32".to_owned(), 1),
            ]
        );
        let mut totals = HashMap::new();
        let nodes = module.collect_calls("kernel", 1, 1, &mut Vec::new(), &mut totals);
        assert_eq!(nodes.len(), 3);
        assert_eq!(totals["air.simdgroup_matrix_16x16x16_widening_multiply_accumulate.s.s.v8i32.v8i8.v8i8.v8i32"], 4);
        assert_eq!(totals["air.wg.barrier"], 1);
        assert_eq!(totals["llvm.agx3.load.with.cachectl.global.v4i32.p1v4i32"], 1);
        assert!(module.unresolved(&["kernel"], 1).is_empty());
        let caller = IrModule::parse("define void @root() {\n  call void @external()\n  call void @llvm.foo()\n}\n");
        assert_eq!(caller.unresolved(&["root"], 1).into_iter().collect::<Vec<_>>(), ["external"]);
        assert!(caller.unresolved(&["root"], 0).is_empty());
    }
}
