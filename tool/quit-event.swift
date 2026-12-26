// Sends a program the quit event of Cmd+Q, or with a reason the one of a log
// off, and says what it answers. For tool/two-copies.py. The same from the
// JavaScript of osascript ended with a crash of osascript.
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
  print("reply", try quit.sendEvent(options: .waitForReply, timeout: 5))
} catch {
  print("error", (error as NSError).code)
}
