//! The only part of Dice that knows about Lalia.
#[cfg(target_arch = "wasm32")]
mod abi;
mod dice;
#[cfg(test)]
mod tests;

use lalia_pane::{Change, Drawing, Effect, Leaf, Place, Reduction, View};

pub fn reduce(_: u32, _: &[Change<'_>]) -> Reduction {
    Reduction::default()
}

fn answer(line: String) -> Drawing {
    Drawing::rows(vec![
        vec![Leaf::Text("Dice".into())],
        vec![Leaf::Text(line)],
    ])
}

pub fn draw(view: &View<'_>) -> Drawing {
    let Place::Answer { argument, random } = view.place else {
        unreachable!()
    };
    let roll = match dice::Roll::parse(argument) {
        Ok(roll) => roll,
        Err(reason) => {
            assert!(random.is_none());
            return answer(reason.into());
        }
    };
    match random {
        None => Drawing {
            effect: Some(Effect::Random(1024, roll.maximum())),
            ..Drawing::default()
        },
        // Any card here could be posted. Exhaustion must end the call.
        Some(block) => answer(roll.draw(block).expect("ran out of random words")),
    }
}
