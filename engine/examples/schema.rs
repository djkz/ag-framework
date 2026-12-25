fn main() -> Result<(), c1::pg::Error> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    print!("{}", runtime.block_on(c1::pg::generate())?);
    Ok(())
}
