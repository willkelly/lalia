// Send one quit event and report its answer. With a reason it is a log off,
// without one it is Cmd+Q.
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
do {
  // Sending can succeed even when the app cancels. keyErrorNumber is a
  // parameter of the reply, not an attribute of the event we sent.
  let reply = try quit.sendEvent(options: .waitForReply, timeout: 5)
  if let number = reply.paramDescriptor(forKeyword: code("errn")) {
    print("reply errn", number.int32Value)
  } else {
    print("reply without errn")
  }
} catch {
  print("error", (error as NSError).code)
}
