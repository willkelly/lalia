//! `lalia_proto::service` for `cloudflare/network.mjs`, and for the command
//! `cloudflare/founder.mjs` and `cloudflare/deploy.mjs`. The host writes an
//! input into memory, calls, and reads the output. It has the clock, the key
//! and the storage; nothing here is imported.
use lalia_proto::ids::{DeviceId, MemberId, NetworkId};
use lalia_proto::roster::device_code;
use lalia_proto::service::{
    Access, Answer, BridgeLine, Change, HouseLine, Input, Login, Refusal, Request, Service,
    Unsigned,
};
use lalia_proto::wire::{self, SignedEnvelope};
use std::cell::RefCell;

#[derive(Default)]
struct Rules {
    service: Option<Service>,
    unsigned: Option<Unsigned>,
}

enum Output {
    Holds(Vec<u8>),
    Sign(Vec<u8>),
}

/// A device, its code, and whether it is confirmed, or active for a bridge.
fn line((device, yes): (DeviceId, bool)) -> String {
    let id: String = device
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("{id} {} {yes}", device_code(device))
}

fn id(input: &mut &[u8]) -> Result<[u8; 32], Refusal> {
    let (id, rest) = input.split_first_chunk().ok_or(Refusal::Wrong)?;
    *input = rest;
    Ok(*id)
}

fn login(input: &mut &[u8]) -> Result<Login, Refusal> {
    let (access, rest) = input.split_first().ok_or(Refusal::Wrong)?;
    *input = rest;
    let access = match access {
        0 => Access::Founder,
        1 => Access::Role,
        2 => Access::NoRole,
        _ => return Err(Refusal::Wrong),
    };
    let member = MemberId::from_bytes(id(input)?);
    Ok(Login { member, access })
}

impl Rules {
    /// The numbers are the places in `ops` of `rules.mjs`.
    fn call(&mut self, op: u32, mut input: &[u8]) -> Result<Output, Refusal> {
        if op == 0 {
            let network = NetworkId::from_bytes(id(&mut input)?);
            let signer = DeviceId::from_bytes(id(&mut input)?);
            let saved = (!input.is_empty())
                .then(|| SignedEnvelope::from_bytes(input))
                .transpose()?;
            self.service = Some(Service::new(network, signer, saved)?);
            return Ok(Output::Holds(Vec::new()));
        }
        // The command checks the line before asking for the network key.
        if op == 16 || op == 17 {
            let text = std::str::from_utf8(input).map_err(|_| Refusal::Wrong)?;
            let house = HouseLine::read(text).ok_or(Refusal::Wrong)?;
            if op == 16 {
                return Ok(Output::Holds(house.network().as_bytes().to_vec()));
            }
            let service = self.service.as_ref().ok_or(Refusal::Wrong)?;
            return Ok(self.answer(house.ask(service)?));
        }
        let service = self.service.as_mut().ok_or(Refusal::Wrong)?;
        let input = match op {
            1 => {
                let name = service.ask(&login(&mut input)?)?;
                return Ok(Output::Holds(name.unwrap_or_default().into()));
            }
            2 => {
                let login = login(&mut input)?;
                Input::Join(login, wire::decode(input)?)
            }
            3 => Input::Change(SignedEnvelope::from_bytes(input)?),
            4 => Input::Read(SignedEnvelope::from_bytes(input)?),
            5 => {
                let next = self.unsigned.take().ok_or(Refusal::Wrong)?;
                service.signed(next, input.try_into().map_err(|_| Refusal::Wrong)?)?;
                return Ok(Output::Holds(Vec::new()));
            }
            6 => {
                let newest = service.newest().map(|r| r.as_bytes().to_vec());
                return Ok(Output::Holds(newest.unwrap_or_default()));
            }
            7 => {
                service.listed(DeviceId::from_bytes(id(&mut input)?))?;
                return Ok(Output::Holds(Vec::new()));
            }
            8 => {
                let request: Request = wire::decode(input)?;
                return Ok(Output::Holds(request.device.as_bytes().to_vec()));
            }
            // For the command: a question, sealed by 10, and what is there.
            9 => {
                let device = (!input.is_empty()).then(|| id(&mut input)).transpose()?;
                let device = device.map(DeviceId::from_bytes);
                let next = service.by_key(device.map(|device| Change::RemoveDevice { device }))?;
                let message = next.message();
                self.unsigned = Some(next);
                return Ok(Output::Sign(message));
            }
            10 => {
                let next = self.unsigned.take().ok_or(Refusal::Wrong)?;
                let signature = input.try_into().map_err(|_| Refusal::Wrong)?;
                let sealed = service.sealed(next, signature)?;
                return Ok(Output::Holds(sealed.as_bytes().to_vec()));
            }
            11 => {
                let lines: Vec<_> = service.of_founder().into_iter().map(line).collect();
                return Ok(Output::Holds(lines.join("\n").into_bytes()));
            }
            12 => {
                let (people, without) = service.people();
                return Ok(Output::Holds(format!("{people} {without}").into_bytes()));
            }
            13 => {
                let text = std::str::from_utf8(input).map_err(|_| Refusal::Wrong)?;
                let Some(BridgeLine::Bridge(device, key)) = BridgeLine::read(text) else {
                    return Err(Refusal::Wrong);
                };
                let next = service.by_key(Some(Change::LetBridgeIn { device, key }))?;
                let message = next.message();
                self.unsigned = Some(next);
                return Ok(Output::Sign(message));
            }
            14 => {
                let lines: Vec<_> = service.bridges().into_iter().map(line).collect();
                return Ok(Output::Holds(lines.join("\n").into_bytes()));
            }
            15 => return Ok(Output::Holds(service.line().to_string().into_bytes())),
            _ => return Err(Refusal::Wrong),
        };
        let answer = service.step(input)?;
        Ok(self.answer(answer))
    }

    fn answer(&mut self, answer: Answer) -> Output {
        match answer {
            Answer::Holds => Output::Holds(Vec::new()),
            Answer::Sign(next) => {
                let message = next.message();
                self.unsigned = Some(next);
                Output::Sign(message)
            }
        }
    }
}

thread_local! {
    static RULES: RefCell<Rules> = RefCell::default();
    static MEMORY: RefCell<Vec<u8>> = RefCell::default();
}

/// Where the host writes `length` bytes for the next call.
#[unsafe(no_mangle)]
pub extern "C" fn input(length: usize) -> *mut u8 {
    MEMORY.with_borrow_mut(|memory| {
        memory.clear();
        memory.resize(length, 0);
        memory.as_mut_ptr()
    })
}

/// The length of the output: 0 holds, 1 to be signed, 2 refused, then its data.
#[unsafe(no_mangle)]
pub extern "C" fn call(op: u32) -> usize {
    let input = MEMORY.take();
    let answer = RULES.with_borrow_mut(|rules| rules.call(op, &input));
    let (kind, data) = match answer {
        Ok(Output::Holds(data)) => (0, data),
        Ok(Output::Sign(message)) => (1, message),
        Err(refusal) => (2, refusal.word().into()),
    };
    let mut output = vec![kind];
    output.extend(data);
    let length = output.len();
    MEMORY.set(output);
    length
}

#[unsafe(no_mangle)]
pub extern "C" fn output() -> *const u8 {
    MEMORY.with_borrow(|memory| memory.as_ptr())
}
