use ic_cdk::query;

#[query(guard = "crate::guards::small_arg", hidden = true)]
fn __get_candid_interface_tmp_hack() -> String {
    include_str!("../../../api/can.did").to_string()
}
