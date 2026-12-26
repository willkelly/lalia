//! Converts a profile to today's form, once, while Lalia is closed:
//! `cargo run --release -p lalia-api --features convert --example convert_profile -- FOLDER`.
//! It can end anywhere. Run it again, and it goes on.
fn main() -> Result<(), lalia_api::api::ApiError> {
    let folder = std::env::args_os().nth(1).expect("the folder of a profile");
    let done = lalia_api::api::convert_profile(folder.as_ref(), &mut |step| {
        println!("{step}");
        Ok(())
    })?;
    println!("{done}");
    Ok(())
}
