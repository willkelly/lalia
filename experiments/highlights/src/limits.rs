use super::{engine, fresh};
use wasmtime::{Instance, Module, Ref, Trap};

#[test]
fn startup_and_answer_share_one_fuel_allowance() -> wasmtime::Result<()> {
    let engine = engine()?;
    // Measure the compiled cost; Wasmtime can change its instruction prices.
    let module = Module::new(
        &engine,
        r#"(module
        (func $start (local i32)
            i32.const 1000 local.set 0
            loop local.get 0 i32.const 1 i32.sub local.tee 0 br_if 0 end)
        (start $start)
        (func (export "answer") (result i32) i32.const 42))"#,
    )?;
    let mut probe = fresh(&engine)?;
    let budget = probe.get_fuel()?;
    assert_eq!(budget, 10_000_000);
    assert_eq!(probe.hostcall_fuel(), 65_536);
    let instance = Instance::new(&mut probe, &module, &[])?;
    let left = probe.get_fuel()?;
    instance
        .get_typed_func::<(), i32>(&mut probe, "answer")?
        .call(&mut probe, ())?;
    let cost = budget - probe.get_fuel()?;
    assert!(left < budget && left > probe.get_fuel()? + 1);
    for fuel in [cost - 1, cost, cost + 1] {
        let mut store = fresh(&engine)?;
        store.set_fuel(fuel)?;
        let instance = Instance::new(&mut store, &module, &[])?;
        let answer = instance.get_typed_func::<(), i32>(&mut store, "answer")?;
        let result = answer.call(&mut store, ());
        if fuel < cost {
            assert_eq!(
                result.unwrap_err().downcast_ref::<Trap>(),
                Some(&Trap::OutOfFuel)
            );
        } else {
            assert_eq!(result?, 42);
            assert_eq!(store.get_fuel()?, fuel - cost);
        }
    }
    Ok(())
}

#[test]
fn store_counts_and_sizes() -> wasmtime::Result<()> {
    let engine = engine()?;
    for (resource, limit) in [("", 8), ("(memory 1)", 1), ("(table 1 funcref)", 2)] {
        let module = Module::new(&engine, format!("(module {resource})"))?;
        for count in [limit - 1, limit, limit + 1] {
            let mut store = fresh(&engine)?;
            let ok = (0..count).all(|_| Instance::new(&mut store, &module, &[]).is_ok());
            assert_eq!(ok, count <= limit, "{resource} × {count}");
        }
    }
    for (pages, slots) in [
        (126, 4094),
        (127, 4095),
        (128, 4096),
        (129, 4096),
        (128, 4097),
    ] {
        let source = format!(
            r#"(module
            (memory (export "m") {pages}) (table (export "t") {slots} funcref))"#
        );
        let module = Module::new(&engine, source)?;
        let mut store = fresh(&engine)?;
        let result = Instance::new(&mut store, &module, &[]);
        if pages > 128 || slots > 4096 {
            assert!(result.is_err(), "{pages} pages, {slots} slots");
            continue;
        }
        let instance = result?;
        let memory = instance.get_memory(&mut store, "m").unwrap();
        let table = instance.get_table(&mut store, "t").unwrap();
        assert_eq!(memory.grow(&mut store, 1).is_ok(), pages < 128);
        assert_eq!(
            table.grow(&mut store, 1, Ref::Func(None)).is_ok(),
            slots < 4096
        );
        assert_eq!(memory.size(&store), (pages + 1).min(128));
        assert_eq!(table.size(&store), (slots + 1).min(4096));
    }
    Ok(())
}
