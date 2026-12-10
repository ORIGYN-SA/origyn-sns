use ic_cdk::update;

#[update(guard = "crate::guards::small_arg")]
async fn commit() {}
