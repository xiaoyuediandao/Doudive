// Reuse the 16 kHz stream already authorized for the active microphone.
// No audio device, network recognizer, asset download or temporary recording.
import AVFoundation
import Foundation
import Speech

@available(macOS 26.0, *)
private protocol Hypothesis: SpeechModuleResult {
    var text: AttributedString { get }
    var alternatives: [AttributedString] { get }
}

@available(macOS 26.0, *)
extension DictationTranscriber.Result: Hypothesis {}
@available(macOS 26.0, *)
extension SpeechTranscriber.Result: Hypothesis {}

@available(macOS 26.0, *)
private final class VoicePreview: @unchecked Sendable {
    private let lock = NSLock()
    private let stream: AsyncStream<AnalyzerInput>.Continuation
    private let format: AVAudioFormat
    private var pending: (Int64, Int64, Bool, [String])?
    private var task: Task<Void, Never>?

    init?() {
        guard let format = AVAudioFormat(commonFormat: .pcmFormatInt16, sampleRate: 16000,
                                        channels: 1, interleaved: false) else { return nil }
        self.format = format
        let (inputs, stream) = AsyncStream<AnalyzerInput>.makeStream(bufferingPolicy: .bufferingOldest(240))
        self.stream = stream
        task = Task.detached(priority: .userInitiated) { [weak self] in
            guard let self else { return }
            await self.consume(inputs)
        }
    }

    private func consume(_ inputs: AsyncStream<AnalyzerInput>) async {
        defer { stream.finish() }
        let mandarin: @Sendable (Locale) -> Bool = {
            $0.identifier.replacingOccurrences(of: "-", with: "_") == "zh_CN"
        }
        // On-device short dictation delivers smaller revisions than the
        // general transcriber. Never download an asset or start a second mic.
        if let locale = await DictationTranscriber.installedLocales.first(where: mandarin) {
            var options = DictationTranscriber.Preset.progressiveShortDictation
            options.reportingOptions.insert(.alternativeTranscriptions)
            let module = DictationTranscriber(locale: locale, preset: options)
            await analyze(inputs, module, module.results)
        } else if SpeechTranscriber.isAvailable,
                  let locale = await SpeechTranscriber.installedLocales.first(where: mandarin) {
            let module = SpeechTranscriber(locale: locale, transcriptionOptions: [],
                                           reportingOptions: [.volatileResults, .fastResults, .alternativeTranscriptions],
                                           attributeOptions: [])
            await analyze(inputs, module, module.results)
        }
    }

    private func analyze<Results: AsyncSequence>(_ inputs: AsyncStream<AnalyzerInput>,
                                                 _ recognizer: any SpeechModule, _ results: Results)
        async where Results.Element: Hypothesis {
        guard let supported = await SpeechAnalyzer.bestAvailableAudioFormat(
                  compatibleWith: [recognizer], considering: format),
              supported.isEqual(format), !Task.isCancelled else { return }
        let analyzer = SpeechAnalyzer(modules: [recognizer],
                                      options: .init(priority: .userInitiated, modelRetention: .lingering))
        do {
            // Supply a short, static navigation vocabulary. Contextual hints
            // are optional on older language assets. No window text is used.
            let hints = AnalysisContext()
            hints.contextualStrings[.general] = [
                "点击", "点一下", "打开", "设置", "帮助", "目录", "返回", "首页", "搜索", "查找", "详情",
                "偏好设置", "上一页", "下一页", "计算器", "浏览器", "备忘录", "日历", "暂停", "停止", "箭头",
                "往下翻一页", "往上翻一页", "向下滚动", "向上滚动", "往下滑", "往上滑", "返回上一页",
                "算一下", "搜索一下", "不要", "先别发送", "先别点"
            ]
            try? await analyzer.setContext(hints)
            try await analyzer.prepareToAnalyze(in: format)
            try Task.checkCancellation()
            try await analyzer.start(inputSequence: inputs)
            // Wait for the acoustic endpoint concurrently with decoding.
            // At end of input the recognizer finalizes smaller word ranges.
            // Never publish a suffix as a new, freestanding command.
            let finish = Task { try await analyzer.finalizeAndFinishThroughEndOfInput() }
            defer { finish.cancel() }
            var first: Int64?
            var last: Int64 = 0
            var words = ""
            var choices: [String] = []
            for try await result in results {
                if Task.isCancelled { break }
                let from = result.range.start.seconds * 16000
                let to = result.range.end.seconds * 16000
                guard from.isFinite, to.isFinite, from >= 0, to >= from,
                      to < 1.0e15 else { continue }
                let text = String(result.text.characters.prefix(350))
                let start = Int64(from.rounded())
                let end = Int64(to.rounded())
                if result.isFinal {
                    if first == nil { first = start }
                    guard start >= last, words.count + text.count < 350 else {
                        throw CancellationError()
                    }
                    // Only the final segment can contribute alternate
                    // spellings. Never splice independent hypotheses.
                    choices = result.alternatives.prefix(5).map {
                        words + String($0.characters.prefix(350))
                    }
                    words += text
                    last = end
                }
                // The recognizer can finalize a range in the middle of a
                // sentence. Keep publishing the complete prefix, including
                // later revisions, until the acoustic endpoint is confirmed.
                // An overlapping suffix must never duplicate finalized words.
                if result.isFinal || start >= last {
                    let partial = result.isFinal ? words : words + text
                    guard partial.count < 350 else { throw CancellationError() }
                    lock.withLock { pending = (first ?? start, end, false, [partial]) }
                }
            }
            try await finish.value
            try Task.checkCancellation()
            if let first, !words.isEmpty {
                lock.withLock { pending = (first, last, true, [words] + choices.filter { $0 != words }) }
            }
        } catch {
            // Rust still owns the original audio and its normal endpoint.
        }
        await analyzer.cancelAndFinishNow()
    }

    func push(_ samples: UnsafePointer<Float>?, _ count: UInt32) -> Bool {
        guard count > 0, count <= 64000,
              let pcm = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: count),
              let target = pcm.int16ChannelData?[0] else { return false }
        pcm.frameLength = count
        if let samples {
            for i in 0..<Int(count) {
                let x = samples[i]
                target[i] = x.isFinite ? Int16(max(-32767, min(32767, x * 32767))) : 0
            }
        } else {
            memset(target, 0, Int(count) * 2)
        }
        // Never lose samples silently. If the recognizer falls behind, drop
        // previews for this session rather than acting on a sentence fragment.
        if case .enqueued = stream.yield(AnalyzerInput(buffer: pcm)) {
            if samples == nil { stream.finish() }
            return true
        }
        return false
    }

    func take(_ from: UnsafeMutablePointer<Int64>, _ to: UnsafeMutablePointer<Int64>,
              _ final: UnsafeMutablePointer<Int32>) -> UnsafeMutablePointer<CChar>? {
        let value = lock.withLock {
            let result = pending
            pending = nil
            return result
        }
        guard let (start, end, stable, text) = value else { return nil }
        from.pointee = start
        to.pointee = end
        final.pointee = stable ? 1 : 0
        guard let bytes = try? JSONEncoder().encode(text) else { return nil }
        return String(decoding: bytes, as: UTF8.self).withCString { strdup($0) }
    }

    func stop() {
        stream.finish()
        task?.cancel()
        task = nil
    }
}

@_cdecl("dd_voice_preview_create")
public func dd_voice_preview_create() -> UnsafeMutableRawPointer? {
    guard #available(macOS 26.0, *), let preview = VoicePreview() else { return nil }
    return Unmanaged.passRetained(preview).toOpaque()
}

@_cdecl("dd_voice_preview_push")
public func dd_voice_preview_push(_ raw: UnsafeMutableRawPointer, _ samples: UnsafePointer<Float>?,
                                  _ count: UInt32) -> Int32 {
    guard #available(macOS 26.0, *) else { return 0 }
    return Unmanaged<VoicePreview>.fromOpaque(raw).takeUnretainedValue().push(samples, count) ? 1 : 0
}

@_cdecl("dd_voice_preview_take")
public func dd_voice_preview_take(_ raw: UnsafeMutableRawPointer, _ from: UnsafeMutablePointer<Int64>,
                                  _ to: UnsafeMutablePointer<Int64>, _ final: UnsafeMutablePointer<Int32>)
 -> UnsafeMutablePointer<CChar>? {
    guard #available(macOS 26.0, *) else { return nil }
    return Unmanaged<VoicePreview>.fromOpaque(raw).takeUnretainedValue().take(from, to, final)
}

@_cdecl("dd_voice_preview_destroy")
public func dd_voice_preview_destroy(_ raw: UnsafeMutableRawPointer) {
    if #available(macOS 26.0, *) {
        Unmanaged<VoicePreview>.fromOpaque(raw).takeRetainedValue().stop()
    }
}
