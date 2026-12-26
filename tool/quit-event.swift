// With a reason, sends a program the quit event of a log off and says what it
// answers. Without one, sends that of Cmd+Q again and again, as an impatient
// person would, until the program no longer refuses, and says how often it did.
// For tool/two-copies.py. The same from the JavaScript of osascript ended with
// a crash of osascript.
// quit-event PROCESS [REASON]
import Foundation

func code(_ word: String) -> FourCharCode {
  word.utf8.reduce(0) { $0 * 256 + FourCharCode($1) }
}

let words = CommandLine.arguments
let quit = NSAppleEventDescriptor(
  eventClass: code("aevt"), eventID: code("quit"),
  targetDescriptor: NSAppleEventDescriptor(processIdentifier: pid_t(words[1])!),
  returnID: AEReturnID(kAutoGenerateReturnID), transactionID: AETransactionID(kAnyTransactionID))
if words.count > 2 {
  quit.setAttribute(NSAppleEventDescriptor(typeCode: code(words[2])), forKeyword: code("why?"))
}
let refusal = -128
var refused = 0
while true {
  var answer = "yes"
  do {
    _ = try quit.sendEvent(options: .waitForReply, timeout: 5)
  } catch {
    let number = (error as NSError).code
    if number == refusal && words.count == 2 {
      refused += 1
      Thread.sleep(forTimeInterval: 0.02)
      continue
    }
    answer = "error \(number)"
  }
  print("refused \(refused), then \(answer)")
  break
}
