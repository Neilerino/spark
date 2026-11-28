// TAG [SPARK-153]

use std::fs;
use std::process::Command;

use spark_ast::BinaryOp;
use spark_codegen::{generate, CodegenInput, TargetSpec};
use spark_mir::{
    BasicBlock, BlockId, Constant, Local, LocalDecl, Mir, MirFunction, Operand, Place, Rvalue,
    Statement, Terminator,
};
use spark_modules::ModulePath;
use spark_resolve::{DefinitionInfo, DefinitionKind, DefinitionTable, Visibility};
use spark_span::Span;
use spark_types::{IntWidth, Ty, TypeTable};

#[test]
fn narrow_switch_uses_first_width_normalized_case() {
    assert_switch(
        IntWidth::I8,
        -5,
        &[(-4, 11), (-3, 12), (-2, 13), (-1, 14), (255, 15)],
        &[11, 12, 13, 14, 77],
    );
}

#[test]
fn dense_switch_handles_large_keys_and_default() {
    assert_switch(
        IntWidth::I64,
        0x1_0000_0000,
        &[
            (0x1_0000_0002, 21),
            (0x1_0000_0003, 22),
            (0x1_0000_0004, 23),
        ],
        &[77, 21, 22, 23, 77],
    );
}

#[test]
fn sparse_and_empty_switches_preserve_the_default() {
    assert_switch(
        IntWidth::I64,
        0,
        &[(1, 11), (3, 13), (5, 15), (8, 18)],
        &[11, 77, 13, 77, 15, 77, 77, 18, 77],
    );
    assert_switch(IntWidth::I64, 0, &[], &[77]);
}

/// Build and execute a post-lowering MIR switch with a dynamic discriminator.
/// The test process supplies argc, so one object exercises every case.
fn assert_switch(width: IntWidth, base: i64, cases: &[(i128, i64)], expected: &[i32]) {
    let mut table = TypeTable::new();
    let c_int = table.intern(Ty::Int(IntWidth::I32));
    let int = table.intern(Ty::Int(IntWidth::I64));
    let narrow = table.intern(Ty::Int(width));
    let mut definitions = DefinitionTable::new();
    let main = definitions.insert(DefinitionInfo::new(
        DefinitionKind::Function,
        spark_intern::sym("main"),
        Span::DUMMY,
        Visibility::Public,
        ModulePath::root(),
    ));
    let local = |index| Place::from_local(Local(index));
    let read = |index| Operand::Copy(local(index));
    let constant = |value| Operand::Constant(Constant::Int(value));
    let cast = |operand, target_ty| Rvalue::Cast { operand, target_ty };
    let assign = |index, rvalue| Statement::Assign {
        place: local(index),
        rvalue,
        span: Span::DUMMY,
    };
    let block_id = |index| BlockId(u32::try_from(index).expect("test block index fits u32"));
    let mut blocks = vec![BasicBlock {
        statements: vec![
            assign(2, cast(read(1), int)),
            assign(3, Rvalue::BinaryOp(BinaryOp::Add, read(2), constant(base))),
            assign(4, cast(read(3), narrow)),
        ],
        terminator: Terminator::SwitchInt {
            discriminant: read(4),
            targets: cases
                .iter()
                .enumerate()
                .map(|(index, &(value, _))| (value, block_id(index + 1)))
                .collect(),
            otherwise: block_id(cases.len() + 1),
        },
        is_cleanup: false,
    }];
    blocks.extend(
        cases
            .iter()
            .map(|&(_, result)| result)
            .chain([77])
            .map(|result| BasicBlock {
                statements: vec![assign(0, cast(constant(result), c_int))],
                terminator: Terminator::Return,
                is_cleanup: false,
            }),
    );
    let function = MirFunction {
        def_id: main,
        param_count: 1,
        return_type: c_int,
        locals: [c_int, c_int, int, int, narrow]
            .into_iter()
            .enumerate()
            .map(|(index, ty)| LocalDecl {
                local: Local(index as u32),
                ty,
                name: None,
                is_user_variable: false,
                mutable: false,
                span: Span::DUMMY,
            })
            .collect(),
        blocks,
        captures: vec![],
        is_async: false,
        span: Span::DUMMY,
    };
    let output = generate(CodegenInput {
        mir: Mir {
            functions: [(main, function)].into_iter().collect(),
        },
        table,
        definitions,
        target: TargetSpec::host(),
        poll_fn_map: Default::default(),
    });
    assert!(!output.diagnostics.has_errors(), "{:?}", output.diagnostics);
    let temp = tempfile::tempdir().expect("switch dispatch temp directory");
    let object = temp.path().join("switch.o");
    let binary = temp.path().join("switch");
    fs::write(&object, output.object_bytes).expect("write switch object");
    let linked = Command::new("cc")
        .arg(&object)
        .arg("-o")
        .arg(&binary)
        .output()
        .expect("link switch object");
    assert!(
        linked.status.success(),
        "{}",
        String::from_utf8_lossy(&linked.stderr)
    );
    for (extra_args, &status) in expected.iter().enumerate() {
        let result = Command::new(&binary)
            .args(std::iter::repeat_n("arg", extra_args))
            .status()
            .expect("run switch executable");
        assert_eq!(result.code(), Some(status), "argc = {}", extra_args + 1);
    }
}
