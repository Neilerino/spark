// TAG [SPARK-153]

use super::*;
use crate::{layout::LayoutCache, TargetSpec};
use cranelift_codegen::ir::{Function, Opcode};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use rustc_hash::FxHashMap;
use spark_mir::{BasicBlock, Local, LocalDecl, MirFunction};
use spark_resolve::{DefId, DefinitionTable};
use spark_span::Span;
use spark_types::IntWidth;

#[test]
fn dense_integer_switch_lowers_to_jump_table() {
    let mut table = TypeTable::new();
    let integer = table.intern(Ty::Int(IntWidth::I64));
    let mir = MirFunction {
        def_id: DefId::new(0),
        return_type: integer,
        param_count: 1,
        locals: [Local(0), Local(1)]
            .map(|local| LocalDecl {
                local,
                ty: integer,
                name: None,
                is_user_variable: false,
                mutable: false,
                span: Span::DUMMY,
            })
            .to_vec(),
        blocks: vec![
            BasicBlock {
                statements: vec![],
                terminator: Terminator::Unreachable,
                is_cleanup: false,
            };
            5
        ],
        captures: vec![],
        is_async: false,
        span: Span::DUMMY,
    };
    let mut backend =
        super::super::CraneliftBackend::new(&TargetSpec::host()).expect("native backend");
    let config = backend.module.target_config();
    let stubs = super::super::runtime::RuntimeStubs::declare_all(
        &mut backend.module,
        config.default_call_conv,
    );
    let mut function = Function::new();
    function.signature = Signature::new(config.default_call_conv);
    function.signature.params.push(AbiParam::new(types::I64));
    let mut storage = FunctionBuilderContext::new();
    let mut ctx = FunctionContext::new(
        FunctionBuilder::new(&mut function, &mut storage),
        &mir,
        &table,
        config.pointer_type(),
        LayoutCache::new(config.pointer_bytes().into()),
        &stubs,
    );
    let entry = ctx.clif_block(BlockId(0));
    ctx.builder.append_block_params_for_function_params(entry);
    ctx.builder.switch_to_block(entry);
    ctx.write_local(Local(1), ctx.builder.block_params(entry)[0]);

    let definitions = DefinitionTable::new();
    let functions = FxHashMap::default();
    let elements = FxHashMap::default();
    let ecx = EmitCtx {
        table: &table,
        definitions: &definitions,
        func_ids: &functions,
        thunk_ids: &functions,
        dtor_ids: &functions,
        elem_dtor_ids: &elements,
        elem_retain_ids: &elements,
        elem_eq_ids: &elements,
        poll_fn_map: &FxHashMap::default(),
        lambda_to_async: &FxHashMap::default(),
    };
    emit_switch_int(
        &mut ctx,
        &Operand::Copy(Place::from_local(Local(1))),
        &[
            (4_294_967_296, BlockId(1)),
            (4_294_967_297, BlockId(2)),
            (4_294_967_298, BlockId(3)),
        ],
        BlockId(4),
        &ecx,
        &mut backend.module,
    );
    let function = &ctx.builder.func;
    assert!(
        function.layout.blocks().any(|block| {
            function
                .layout
                .block_insts(block)
                .any(|inst| function.dfg.insts[inst].opcode() == Opcode::BrTable)
        }),
        "dense cases should use a jump table: {function}"
    );
}
