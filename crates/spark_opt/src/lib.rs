// TAG [SPARK-153]

//! Spark-specific MIR optimizations. Cranelift optimizes scalar operations
//! and control flow during native code generation.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::cast_possible_truncation)]

mod deforest;

use spark_diagnostics::Diagnostics;
use spark_mir::Mir;
use spark_resolve::DefinitionTable;
use spark_types::TypeTable;

/// Controls whether optimization passes run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OptLevel {
    /// Skip all optimization passes (pass MIR through unchanged).
    None,
    /// Run all optimization passes (default).
    #[default]
    Basic,
}

/// Input to the optimization pass.
#[derive(Debug)]
pub struct OptInput {
    /// The MIR to optimize.
    pub mir: Mir,
    /// The type table (passed through unchanged).
    pub table: TypeTable,
    /// Definition table from the resolver.
    pub definitions: DefinitionTable,
    /// Optimization level.
    pub opt_level: OptLevel,
}

/// Output from the optimization pass.
#[derive(Debug)]
pub struct OptOutput {
    /// The optimized MIR.
    pub mir: Mir,
    /// The type table (passed through unchanged).
    pub table: TypeTable,
    /// Diagnostics accumulated during optimization.
    pub diagnostics: Diagnostics,
}

/// Runs range deforestation when MIR optimization is enabled.
#[must_use]
pub fn optimize(input: OptInput) -> OptOutput {
    let OptInput {
        mut mir,
        table,
        definitions,
        opt_level,
    } = input;

    let diagnostics = Diagnostics::new();

    if opt_level != OptLevel::None {
        for func in mir.functions.values_mut() {
            deforest::deforest(func, &definitions);
        }
    }

    OptOutput {
        mir,
        table,
        diagnostics,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spark_mir::{
        BasicBlock, Constant, Local, LocalDecl, Mir, MirFunction, Operand, Place, Rvalue,
        Statement, Terminator,
    };
    use spark_resolve::DefId;
    use spark_span::Span;
    use spark_types::TypeId;
    use std::collections::HashMap;

    /// Creates a minimal `OptInput` with no functions.
    fn empty_input() -> OptInput {
        OptInput {
            mir: Mir {
                functions: HashMap::new(),
            },
            table: TypeTable::new(),
            definitions: DefinitionTable::new(),
            opt_level: OptLevel::default(),
        }
    }

    #[test]
    fn empty_input_passes() {
        let output = optimize(empty_input());
        assert!(!output.diagnostics.has_errors());
        assert!(output.mir.functions.is_empty());
    }

    #[test]
    fn opt_level_controls_range_deforestation() {
        let func = MirFunction {
            def_id: DefId::new(0),
            param_count: 0,
            return_type: TypeId::ERROR,
            locals: [Local(0), Local(1)]
                .map(|local| LocalDecl {
                    local,
                    ty: TypeId::ERROR,
                    name: None,
                    is_user_variable: false,
                    mutable: false,
                    span: Span::DUMMY,
                })
                .to_vec(),
            blocks: vec![BasicBlock {
                statements: vec![Statement::Assign {
                    place: Place::from_local(Local(1)),
                    rvalue: Rvalue::ListRange {
                        start: Operand::Constant(Constant::Int(0)),
                        end: Operand::Constant(Constant::Int(10)),
                        inclusive: false,
                        step: Operand::Constant(Constant::Int(1)),
                    },
                    span: Span::DUMMY,
                }],
                terminator: Terminator::Return,
                is_cleanup: false,
            }],
            captures: vec![],
            is_async: false,
            span: Span::DUMMY,
        };

        for opt_level in [OptLevel::None, OptLevel::Basic] {
            let output = optimize(OptInput {
                mir: Mir {
                    functions: [(func.def_id, func.clone())].into(),
                },
                table: TypeTable::new(),
                definitions: DefinitionTable::new(),
                opt_level,
            });
            let statements = output.mir.functions[&func.def_id].blocks[0]
                .statements
                .as_slice();
            match opt_level {
                OptLevel::None => assert!(matches!(
                    statements,
                    [Statement::Assign {
                        rvalue: Rvalue::ListRange { .. },
                        ..
                    }]
                )),
                OptLevel::Basic => assert!(matches!(statements, [Statement::Nop])),
            }
        }
    }

    #[test]
    fn passthrough_simple_function() {
        // A trivial function: _0 = const 42; return
        let func = MirFunction {
            def_id: DefId::new(0),
            param_count: 0,
            return_type: TypeId::ERROR,
            locals: vec![LocalDecl {
                local: Local(0),
                ty: TypeId::ERROR,
                name: None,
                is_user_variable: false,
                mutable: false,
                span: Span::DUMMY,
            }],
            blocks: vec![BasicBlock {
                statements: vec![Statement::Assign {
                    place: Place::from_local(Local(0)),
                    rvalue: Rvalue::Use(Operand::Constant(Constant::Int(42))),
                    span: Span::DUMMY,
                }],
                terminator: Terminator::Return,
                is_cleanup: false,
            }],
            captures: vec![],
            is_async: false,
            span: Span::DUMMY,
        };

        let mut functions = HashMap::new();
        functions.insert(DefId::new(0), func);

        let output = optimize(OptInput {
            mir: Mir { functions },
            table: TypeTable::new(),
            definitions: DefinitionTable::new(),
            opt_level: OptLevel::default(),
        });

        assert!(!output.diagnostics.has_errors());
        assert_eq!(output.mir.functions.len(), 1);

        let func = output.mir.functions.values().next().unwrap();
        assert_eq!(func.blocks.len(), 1);
        assert_eq!(func.blocks[0].statements.len(), 1);
    }

    /// Full pipeline helper: lex → parse → resolve → type-check → HIR → MIR → optimize.
    fn optimize_source(source: &str) -> OptOutput {
        optimize_source_with_level(source, OptLevel::default())
    }

    fn optimize_source_with_level(source: &str, opt_level: OptLevel) -> OptOutput {
        use spark_lexer::Lexer;
        use spark_modules::{ModuleGraph, ModuleInfo, ModulePath};
        use spark_parser::parse;
        use spark_resolve::{resolve, ResolverInput};
        use spark_span::FileId;
        use spark_types::{check, TypeCheckerInput};

        fn make_graph(file_id: spark_span::FileId, ast: &spark_ast::Ast) -> ModuleGraph {
            use spark_ast::Item;

            let module_path = ModulePath::from_single(spark_intern::sym("test"));
            let mut graph = ModuleGraph::default();
            let mut module_info = ModuleInfo::new(module_path.clone());
            module_info.files.push(file_id);
            for item in &ast.items {
                let name = match item {
                    Item::Function(f) => Some(f.name.name),
                    Item::Struct(s) => Some(s.name.name),
                    Item::Enum(e) => Some(e.name.name),
                    Item::Interface(i) => Some(i.name.name),
                    Item::TypeAlias(t) => Some(t.name.name),
                    Item::TypeDef(t) => Some(t.name.name),
                    Item::Const(c) => Some(c.name.name),
                    Item::Binding(_) => None,
                };
                if let Some(n) = name {
                    module_info.exports.insert(n);
                }
            }
            graph.modules.insert(module_path.clone(), module_info);
            graph.compilation_order.push(module_path);
            graph
        }

        let file_id = FileId::new(0);
        let tokens = Lexer::new(file_id, source).tokenize();
        let (ast, _) = parse(tokens, file_id);
        let graph = make_graph(file_id, &ast);
        let mut asts = HashMap::new();
        asts.insert(file_id, ast);

        let resolver_output = resolve(ResolverInput { graph, asts });

        let type_output = check(TypeCheckerInput {
            resolved: &resolver_output.resolved,
            definitions: &resolver_output.definitions,
            graph: ModuleGraph::default(),
        });

        let hir_output = spark_hir::lower(spark_hir::HirInput {
            resolved: resolver_output.resolved,
            definitions: resolver_output.definitions,
            table: type_output.table,
            builtins: type_output.builtins,
        });

        let mir_output = spark_mir::lower(spark_mir::MirInput {
            hir: hir_output.hir,
            table: hir_output.table,
            definitions: DefinitionTable::new(),
        });

        optimize(OptInput {
            mir: mir_output.mir,
            table: mir_output.table,
            definitions: DefinitionTable::new(),
            opt_level,
        })
    }

    #[test]
    fn optimize_void_function() {
        let output = optimize_source("fn main(): Void { }");
        assert!(
            !output.diagnostics.has_errors(),
            "Errors: {:?}",
            output
                .diagnostics
                .iter()
                .map(|d| &d.message)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn optimize_arithmetic() {
        let output = optimize_source("fn f(): Int { return 2 + 3 }");
        assert!(!output.diagnostics.has_errors());
    }

    #[test]
    fn division_and_remainder_reach_backend() {
        use spark_ast::BinaryOp::{Div, Mod, Shr};

        let source = "fn f(x: Int, divisor: Int): Int {
            return x / 1 + x % 1 + x / 4 + x % 4 + x / divisor + x % divisor
        }";
        for level in [OptLevel::None, OptLevel::Basic] {
            let output = optimize_source_with_level(source, level);
            let func = output.mir.functions.values().next().expect("function");
            let operators: Vec<_> = func
                .blocks
                .iter()
                .flat_map(|block| &block.statements)
                .filter_map(|statement| match statement {
                    Statement::Assign {
                        rvalue: Rvalue::BinaryOp(op, ..),
                        ..
                    } => Some(*op),
                    _ => None,
                })
                .collect();

            assert_eq!(
                operators.iter().filter(|&&op| op == Div).count(),
                3,
                "{level:?}"
            );
            assert_eq!(
                operators.iter().filter(|&&op| op == Mod).count(),
                3,
                "{level:?}"
            );
            assert!(!operators.contains(&Shr), "{level:?}");
        }
    }

    #[test]
    fn optimize_if_else() {
        let output = optimize_source("fn f(x: Bool): Int { return if x { 1 } else { 2 } }");
        assert!(!output.diagnostics.has_errors());
    }

    #[test]
    fn direct_calls_reach_backend() {
        let output = optimize_source(
            "fn step(value: Int): Int { return value + 1 }\n\
             fn main(): Int { return step(41) }",
        );
        let functions = &output.mir.functions;
        assert!(
            functions.values().any(|function| {
                function.blocks.iter().any(|block| {
                    let Terminator::Call { func, .. } = &block.terminator else {
                        return false;
                    };
                    function
                        .resolve_callee_def_id(func)
                        .is_some_and(|callee| functions.contains_key(&callee))
                })
            }),
            "ordinary calls must reach native code generation"
        );
    }

    #[test]
    fn optimize_multiple_functions() {
        let output = optimize_source(
            "fn a(): Int { return 1 }\nfn b(): Int { return 2 }\nfn c(): Int { return 3 }",
        );
        assert!(!output.diagnostics.has_errors());
        assert_eq!(output.mir.functions.len(), 3);
    }
}
