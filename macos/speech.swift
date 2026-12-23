// Speech to text for Thumbi on macOS 26 and later, with the system's own
// engine: nothing said leaves the Mac. Thumbi runs this program and reads
// one JSON object a line from it.
//
//   thumbi-speech languages        what the Mac can understand
//   thumbi-speech get <language>   have macOS download a language
//   thumbi-speech listen <lang>    write down the microphone until stdin ends
//   thumbi-speech file <lang> <f>  the same of a recording (for checks)

import AVFoundation
import Foundation
import Speech

setvbuf(stdout, nil, _IOLBF, 0)

func say(_ event: [String: Any]) {
  guard let data = try? JSONSerialization.data(withJSONObject: event, options: [.sortedKeys]),
    let line = String(data: data, encoding: .utf8)
  else { return }
  print(line)
}

func fail(_ why: String) -> Never {
  say(["error": why])
  exit(1)
}

func transcriber(_ language: String) async -> SpeechTranscriber {
  guard SpeechTranscriber.isAvailable else {
    fail("This Mac can't turn speech into text.")
  }
  let wanted = Locale(identifier: language)
  let known = await SpeechTranscriber.supportedLocales
  guard let locale = known.first(where: { $0.identifier == wanted.identifier }) else {
    fail("This Mac doesn't understand that language.")
  }
  return SpeechTranscriber(
    locale: locale, transcriptionOptions: [], reportingOptions: [.volatileResults],
    attributeOptions: [])
}

func languages() async {
  guard SpeechTranscriber.isAvailable else {
    say(["languages": [Any]()])
    return
  }
  let here = Set(await SpeechTranscriber.installedLocales.map(\.identifier))
  let english = Locale(identifier: "en")
  let region = Locale.current.region?.identifier
  let preferred = Set(
    Locale.preferredLanguages.compactMap {
      Locale.Language(identifier: $0).languageCode?.identifier
    })
  let all = await SpeechTranscriber.supportedLocales.map { locale -> [String: Any] in
    [
      "id": locale.identifier,
      "name": english.localizedString(forIdentifier: locale.identifier) ?? locale.identifier,
      "here": here.contains(locale.identifier),
      // (Of the Mac's region, or one of its languages other than English:
      // there are many kinds of that.)
      "near": locale.region?.identifier == region
        || (locale.language.languageCode?.identifier).map {
          $0 != "en" && preferred.contains($0)
        } ?? false,
    ]
  }
  say(["languages": all])
}

func get(_ language: String) async throws {
  let module = await transcriber(language)
  if let request = try await AssetInventory.assetInstallationRequest(supporting: [module]) {
    let watch = Task {
      while !Task.isCancelled {
        say(["getting": request.progress.fractionCompleted])
        try? await Task.sleep(for: .milliseconds(500))
      }
    }
    defer { watch.cancel() }
    try await request.downloadAndInstall()
  }
  say(["got": language])
}

/// Write down what the engine understands: what is settled, and its guess
/// of the rest.
func write(_ module: SpeechTranscriber) -> Task<Void, Error> {
  Task {
    var settled = ""
    for try await result in module.results {
      let text = String(result.text.characters)
      if result.isFinal {
        settled += text
        say(["text": settled])
      } else {
        say(["text": settled + text])
      }
    }
    say(["done": settled])
  }
}

/// The language is on this Mac, and kept for this program. Nothing is
/// downloaded here: that is `get`, which the user asks for.
func ready(_ module: SpeechTranscriber, _ language: String) async throws {
  let here = await SpeechTranscriber.installedLocales
  guard let locale = here.first(where: { $0.identifier == language }) else {
    fail("This language isn't on this Mac yet.")
  }
  if await AssetInventory.status(forModules: [module]) != .installed {
    // (Only so many may be kept at a time: the others make room.)
    for other in await AssetInventory.reservedLocales where other.identifier != language {
      await AssetInventory.release(reservedLocale: other)
    }
    try await AssetInventory.reserve(locale: locale)
  }
}

func file(_ language: String, _ path: String) async throws {
  let module = await transcriber(language)
  try await ready(module, language)
  let writing = write(module)
  let analyzer = SpeechAnalyzer(modules: [module])
  let audio = try AVAudioFile(forReading: URL(fileURLWithPath: path))
  if let last = try await analyzer.analyzeSequence(from: audio) {
    try await analyzer.finalizeAndFinish(through: last)
  } else {
    await analyzer.cancelAndFinishNow()
  }
  try await writing.value
}

func listen(_ language: String) async throws {
  guard await AVCaptureDevice.requestAccess(for: .audio) else {
    fail(
      "Thumbi may not use the microphone. Allow it in System Settings, Privacy & Security, "
        + "Microphone.")
  }
  let module = await transcriber(language)
  try await ready(module, language)
  let analyzer = SpeechAnalyzer(modules: [module])
  guard let format = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [module])
  else { fail("The microphone's sound can't be used.") }
  let engine = AVAudioEngine()
  let from = engine.inputNode.outputFormat(forBus: 0)
  guard from.sampleRate > 0, from.channelCount > 0 else { fail("No microphone is connected.") }
  guard let converter = AVAudioConverter(from: from, to: format) else {
    fail("The microphone's sound can't be used.")
  }
  let (input, feed) = AsyncStream<AnalyzerInput>.makeStream()
  engine.inputNode.installTap(onBus: 0, bufferSize: 4096, format: from) { buffer, _ in
    let room = Double(buffer.frameLength) * format.sampleRate / from.sampleRate
    guard
      let out = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(room) + 64)
    else { return }
    var given = false
    var problem: NSError?
    converter.convert(to: out, error: &problem) { _, status in
      status.pointee = given ? .noDataNow : .haveData
      defer { given = true }
      return given ? nil : buffer
    }
    if problem == nil && out.frameLength > 0 {
      feed.yield(AnalyzerInput(buffer: out))
    }
  }
  let writing = write(module)
  try await analyzer.start(inputSequence: input)
  engine.prepare()
  try engine.start()
  say(["listening": true])
  // Until Thumbi closes stdin (or is gone).
  await withCheckedContinuation { (go: CheckedContinuation<Void, Never>) in
    DispatchQueue.global().async {
      while readLine() != nil {}
      go.resume()
    }
  }
  engine.stop()
  engine.inputNode.removeTap(onBus: 0)
  feed.finish()
  try await analyzer.finalizeAndFinishThroughEndOfInput()
  try await writing.value
}

let args = Array(CommandLine.arguments.dropFirst())
do {
  switch (args.first, args.count) {
  case ("languages", 1): await languages()
  case ("get", 2): try await get(args[1])
  case ("listen", 2): try await listen(args[1])
  case ("file", 3): try await file(args[1], args[2])
  default: fail("Unknown request.")
  }
} catch {
  fail(error.localizedDescription)
}
