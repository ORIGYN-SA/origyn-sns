use ic_cdk::query;

#[query(hidden = true, guard = "crate::limits::quota::<()>")]
fn __get_candid_interface_tmp_hack() -> String {
    include_str!("../../../api/can.did").to_string()
}
