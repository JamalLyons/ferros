use ferros_sdk::{BreakpointLocation, LaunchSpec, Target};

fn main() -> ferros_sdk::Result<()>
{
    let program = std::env::args().nth(1).expect("usage: inspect_locals <binary> [function]");
    let function = std::env::args().nth(2).unwrap_or_else(|| "main".to_owned());

    let controller = ferros_sdk::native()?;
    controller.start(Target::Launch(LaunchSpec::new(&program)))?;
    controller.set_breakpoint(BreakpointLocation::Function(function))?;
    controller.continue_and_wait(None)?;
    controller.step_over_and_wait(None)?;
    for local in controller.locals()? {
        println!("{} = {}", local.name, local.text);
    }
    Ok(())
}
