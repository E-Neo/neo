//! Stage 1 elaborator slice: Surf to kernel terms.

#![cfg(not(target_family = "wasm"))]

use std::path::PathBuf;

use neo::core::{PrimLit, const_};
use neo::elab::elaborate_program;
use neo::env::Globals;
use neo::eval::{eval, force};
use neo::prelude::new_globals;
use neo::value::V;

fn with_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(f)
        .expect("spawn worker")
        .join()
        .expect("worker");
}

fn load(relative: &str) -> Globals {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(relative);
    let program = neo::load::parse_file(path).expect("load Stage 1 source");
    let mut globals = new_globals().expect("prelude");
    elaborate_program(&mut globals, &program).expect("elaborate Stage 1 source");
    globals
}

fn call(globals: &Globals, name: &str) -> V {
    force(globals, eval(globals, &Vec::new(), &const_(name)))
}

fn u32_of(globals: &Globals, name: &str) -> u32 {
    match &*call(globals, name) {
        neo::value::Val::PrimLit(PrimLit::U32(n)) => *n,
        other => panic!("`{name}` is not U32: {other:?}"),
    }
}

#[test]
fn elaborator_slice_passes() {
    with_stack(|| {
        let globals = load("stage1/tests_native.neo");
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_identity"),
            1
        );
        assert_eq!(u32_of(&globals, "tests::elab_checks::demo_elab_add"), 1);
        assert_eq!(u32_of(&globals, "tests::elab_checks::demo_elab_let"), 1);
        assert_eq!(u32_of(&globals, "tests::elab_checks::demo_elab_lambda"), 1);
        assert_eq!(u32_of(&globals, "tests::elab_checks::demo_elab_pi"), 1);
        assert_eq!(u32_of(&globals, "tests::elab_checks::demo_elab_rejects"), 1);
        assert_eq!(u32_of(&globals, "tests::elab_checks::demo_elab_two_fns"), 1);
        assert_eq!(u32_of(&globals, "tests::elab_checks::demo_elab_forward"), 1);
        assert_eq!(
            u32_of(
                &globals,
                "tests::elab_checks::demo_elab_termination_rejects"
            ),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::elab_checks::demo_elab_termination_accepts"
            ),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_positivity_bad"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_positivity_good"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_param_enum"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_param_enum_bad"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_param_enum_pair"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_program_rejects"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_enum_color"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_enum_fields"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_enum_parameterized"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_ctor_nullary"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_ctor_field"),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::elab_checks::demo_elab_ctor_rejects_bad_field"
            ),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_match_color"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_match_field"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_match_missing"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_match_bad_body"),
            1
        );
        assert_eq!(u32_of(&globals, "tests::elab_checks::demo_elab_nat"), 1);
        assert_eq!(u32_of(&globals, "tests::elab_checks::demo_elab_bool"), 1);
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_list_type"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_option_type"),
            1
        );
        assert_eq!(u32_of(&globals, "tests::elab_checks::demo_elab_bad_nat"), 1);
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_nat_eval"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_bool_eval"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_enum_ctor_eval"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_list_nil"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_list_cons"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_option_some"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_option_none"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_result_ok"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_list_bad"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_list_eval"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_check_arg_nil"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_check_arg_some"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_check_arg_bad"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_string_length"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_string_concat"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_bytes_get"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_bytes_slice"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_u32_to_byte"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_method_bad"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_method_bad_arg"),
            1
        );
        assert_eq!(u32_of(&globals, "tests::elab_checks::demo_elab_eq_prop"), 1);
        assert_eq!(u32_of(&globals, "tests::elab_checks::demo_elab_eq_bad"), 1);
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_list_len"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_list_is_empty"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_list_append"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_list_reverse"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_string_is_empty"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_bytes_to_str"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_list_append_bad"),
            1
        );
        assert_eq!(u32_of(&globals, "tests::elab_checks::demo_elab_io_pure"), 1);
        assert_eq!(u32_of(&globals, "tests::elab_checks::demo_elab_io_bind"), 1);
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_io_pure_bad"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_io_bind_bad"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_delta_eval"),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::elab_checks::demo_elab_delta_recursive_rejects"
            ),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_inline_module"),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::elab_checks::demo_elab_nested_inline_module"
            ),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_module_local_ref"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_module_enum"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_module_use"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_module_use_group"),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::elab_checks::demo_elab_duplicate_enum_modules"
            ),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_symbol_intern"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_list_reverse_call"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_list_len_call"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_list_append_call"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_list_is_empty_call"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_list_call_bad"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_dump_identity"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_string_literal"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_bytes_literal"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_literal_mismatch"),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::elab_checks::demo_elab_string_length_literal"
            ),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::elab_checks::demo_elab_bytes_slice_literal"
            ),
            1
        );
        assert_eq!(u32_of(&globals, "tests::elab_checks::demo_elab_u32_eq"), 1);
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_string_eq"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_bytes_eq"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_string_add_bad"),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::elab_checks::demo_elab_rejects_option_is_some"
            ),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::elab_checks::demo_elab_rejects_option_is_none"
            ),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::elab_checks::demo_elab_rejects_result_is_ok"
            ),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::elab_checks::demo_elab_rejects_result_is_err"
            ),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_implicit_identity"),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::elab_checks::demo_elab_implicit_identity_bad"
            ),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_two_programs"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_nested_pattern"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_borrow_params"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_alias_chain"),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::elab_checks::demo_elab_alias_struct_forward"
            ),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::elab_checks::demo_elab_alias_parameterized"
            ),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_alias_enum"),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::elab_checks::demo_elab_alias_unknown_rejects"
            ),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::elab_checks::demo_elab_alias_non_type_rejects"
            ),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::elab_checks::demo_elab_alias_recursive_rejects"
            ),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::elab_checks::demo_elab_alias_prelude_rejects"
            ),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::elab_checks::demo_elab_alias_module_primitive"
            ),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_index_read"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_index_assign"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_index_inout_assign"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_field_assign"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_proj_assign"),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_array_assign"),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::elab_checks::demo_elab_index_immutable_rejects"
            ),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::elab_checks::demo_elab_index_wrong_type_rejects"
            ),
            1
        );
        assert_eq!(
            u32_of(
                &globals,
                "tests::elab_checks::demo_elab_index_non_vec_rejects"
            ),
            1
        );
        assert_eq!(
            u32_of(&globals, "tests::elab_checks::demo_elab_index_move_rejects"),
            1
        );
    });
}
