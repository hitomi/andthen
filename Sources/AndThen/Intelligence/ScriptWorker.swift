import Darwin
import Foundation
import JavaScriptCore

struct ScriptJob: Codable, Sendable {
    var code: String
    var text: String
    var arguments: [String: Argument] = [:]

    enum Argument: Codable, Sendable {
        case text(String)
        case toggle(Bool)
        var value: Any {
            switch self {
            case .text(let text): return text
            case .toggle(let flag): return flag
            }
        }
    }

    var inputSize: Int {
        arguments.reduce(text.utf8.count) { size, pair in
            let count = size + pair.key.utf8.count
            if case .text(let text) = pair.value { return count + text.utf8.count }
            return count + 1
        }
    }
}

struct ScriptResult: Codable, Sendable, Equatable {
    var text: String?
    var error: String?
}

enum ScriptWorker {
    static let flag = "--andthen-script-worker"
    static let outputLimit = 4 * 1024 * 1024
    static let codeLimit = 128 * 1024
    static let maximumWireSize = 28 * 1024 * 1024
    static let memoryExit: Int32 = 74

    /// The executable checks this before creating NSApplication, opening a store or installing hooks.
    static func runIfRequested() -> Bool {
        guard CommandLine.arguments.dropFirst().first == flag else { return false }
        let timer = DispatchSource.makeTimerSource(queue: .global(qos: .userInitiated))
        timer.schedule(deadline: .now(), repeating: .milliseconds(25))
        timer.setEventHandler {
            var usage = rusage()
            if getrusage(RUSAGE_SELF, &usage) == 0 && usage.ru_maxrss > 256 * 1024 * 1024 {
                _exit(memoryExit)
            }
        }
        timer.resume()
        defer { timer.cancel() }
        do {
            var data = Data()
            while let packet = try FileHandle.standardInput.read(upToCount: 65536), !packet.isEmpty {
                data.append(packet)
                if data.count > maximumWireSize { return true }
            }
            let job = try JSONDecoder().decode(ScriptJob.self, from: data)
            let reply = run(job)
            try FileHandle.standardOutput.write(contentsOf: JSONEncoder().encode(reply))
        } catch { return true }
        return true
    }

    // No Swift/Objective-C objects or callbacks are exported into the JS global object.
    // Full JSON validation is separate from formatting: keep literal numbers and duplicate keys.
    private static let prelude = #"""
        (() => {
          'use strict';
          const alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
          const encode = value => {
            // Convert code points directly. A percent-escaped copy and millions of
            // regular-expression matches would exhaust the worker on long CJK input.
            const s=String(value), chunks=[];
            let out='', n=0, bits=0, length=0;
            const emit = byte => {
              if(++length>3145728) throw Error('输入过长，编码后将超过 4 MiB。');
              n=(n<<8)|byte;
              bits+=8;
              while(bits>=6) {
                bits-=6;
                out+=alphabet[(n>>bits)&63];
              }
              if(out.length>=16384){chunks.push(out);out=''}
            };
            for (let i=0; i<s.length; i++) {
              const p=s.codePointAt(i);
              if(p<128) emit(p);
              else if(p<2048) {emit(192|(p>>6));emit(128|(p&63))}
              else if(p>=0xd800 && p<=0xdfff) throw Error('输入不是有效的 Unicode 文字。');
              else if(p<65536){emit(224|(p>>12));emit(128|((p>>6)&63));emit(128|(p&63))}
              else {
                i++;
                emit(240|(p>>18));emit(128|((p>>12)&63));emit(128|((p>>6)&63));emit(128|(p&63));
              }
            }
            if(bits) out+=alphabet[(n<<(6-bits))&63]+(bits===2?'==':'=');
            chunks.push(out);
            return chunks.join('');
          };
          const decode = s => {
            const data=String(s).replace(/\s+/g,'');
            if (!/^[A-Za-z0-9+/]*={0,2}$/.test(data) || data.length%4 !== 0) throw Error('Base64 格式无效。');
            const chunks=[], codepoints=[];
            const invalid=()=>{throw Error('解码结果不是有效的 UTF-8 文字。')};
            let bits=0, n=0, remaining=0, min=0, point=0;
            for (let i=0;i<data.length && data[i]!=='=';i++) {
              n=(n<<6)|alphabet.indexOf(data[i]); bits+=6;
              if (bits<8) continue;
              bits-=8;
              const byte=(n>>bits)&255;
              if (remaining) {
                if((byte&192)!==128) invalid();
                point=(point<<6)|(byte&63);
                if(--remaining) continue;
                if(point<min || point>0x10ffff || (point>=0xd800 && point<=0xdfff)) invalid();
              } else if(byte<128) point=byte;
              else if(byte>=194 && byte<224){remaining=1;min=128;point=byte&31;continue}
              else if(byte>=224 && byte<240){remaining=2;min=2048;point=byte&15;continue}
              else if(byte>=240 && byte<245){remaining=3;min=65536;point=byte&7;continue}
              else invalid();
              codepoints.push(point);
              if(codepoints.length===8192){chunks.push(String.fromCodePoint(...codepoints));codepoints.length=0}
            }
            if ((n & ((1<<bits)-1))!==0) throw Error('Base64 填充无效。');
            if (remaining) invalid();
            chunks.push(String.fromCodePoint(...codepoints));
            return chunks.join('');
          };
          const pretty = (text,compact) => {
            try { JSON.parse(text) } catch { throw Error('JSON 格式无效。') }
            const tokens=String(text).match(/"(?:[^"\\]|\\.)*"|[\[\]{},:]|[^\s\[\]{},:"]+/gu);
            let out='', depth=0;
            const line=()=>compact?'':'\n'+'  '.repeat(depth);
            for(let i=0;i<tokens.length;i++){
              const t=tokens[i];
              if(t==='{'||t==='['){
                if(++depth>256) throw Error('JSON 嵌套超过 256 层。');
                out+=t;
                if(!['}',']'].includes(tokens[i+1])) out+=line();
              } else if(t==='}'||t===']'){
                depth--;
                if(!['{','['].includes(tokens[i-1])) out+=line();
                out+=t;
              } else if(t===',') out+=','+line();
              else if(t===':') out+=compact?':':': ';
              else out+=t;
              if(out.length>4194304) throw Error('输出超过 4 MiB。');
            }
            return out;
          };
          globalThis.base64=Object.freeze({encode,decode});
          globalThis.json=Object.freeze({format:s=>pretty(s,false),compact:s=>pretty(s,true)});
        })();
        """#

    private static func run(_ job: ScriptJob) -> ScriptResult {
        guard job.code.utf8.count <= codeLimit, job.inputSize <= outputLimit else {
            return ScriptResult(error: String(localized: "输入或脚本过长。"))
        }
        guard let context = JSContext() else { return ScriptResult(error: String(localized: "无法启动 JavaScriptCore。")) }
        context.evaluateScript(prelude)
        // Preserve the original function scope for scripts declaring their own local params.
        var arguments: [Any] = [job.text]
        if !job.arguments.isEmpty { arguments.append(job.arguments.mapValues(\.value)) }
        let signature = job.arguments.isEmpty ? "input" : "input, params"
        let function = context.evaluateScript("(function(\(signature)){'use strict';\n" + job.code + "\n})")
        if let error = context.exception { return exception(error) }
        let value = function?.call(withArguments: arguments)
        if let error = context.exception { return exception(error) }
        guard let value, value.isString else { return ScriptResult(error: String(localized: "脚本应通过 return 返回一段文字。")) }
        guard let string = JSValueToStringCopy(context.jsGlobalContextRef, value.jsValueRef, nil) else {
            return ScriptResult(error: String(localized: "无法读取脚本结果。"))
        }
        defer { JSStringRelease(string) }
        let length = JSStringGetLength(string)
        guard length <= outputLimit else { return ScriptResult(error: String(localized: "脚本输出超过 4 MiB。")) }
        if length == 0 { return ScriptResult(text: "") }
        // JS strings may contain unpaired UTF-16 surrogates. Do not silently
        // replace them with U+FFFD before the result reaches a second script.
        guard let raw = JSStringGetCharactersPtr(string),
            let text = String(validating: UnsafeBufferPointer(start: raw, count: length), as: UTF16.self)
        else { return ScriptResult(error: String(localized: "脚本结果不是有效的 Unicode 文字。")) }
        guard text.utf8.count <= outputLimit else { return ScriptResult(error: String(localized: "脚本输出超过 4 MiB。")) }
        return ScriptResult(text: text)
    }
    private static func exception(_ value: JSValue) -> ScriptResult {
        // Bound the exception before bridging it. One grapheme can contain
        // millions of combining characters, so a Character prefix is not a cap.
        guard let context = value.context,
            let string = JSValueToStringCopy(context.jsGlobalContextRef, value.jsValueRef, nil)
        else { return ScriptResult(error: String(localized: "脚本异常，无法读取错误信息。")) }
        defer { JSStringRelease(string) }
        let length = JSStringGetLength(string)
        guard let raw = JSStringGetCharactersPtr(string), length > 0 else {
            return ScriptResult(error: String(localized: "脚本抛出了空异常。"))
        }
        let prefix = String(
            decoding: UnsafeBufferPointer(start: raw, count: min(720, length)), as: UTF16.self)
        return ScriptResult(error: String(localized: "脚本异常 · ") + prefix + (length > 720 ? "…" : ""))
    }
}

private final class ScriptProcess: @unchecked Sendable {
    let process = Process()
    private let lock = NSLock()
    private var reason: String?
    func interrupt(_ message: String) {
        lock.lock()
        defer { lock.unlock() }
        if reason == nil { reason = message }
        if process.isRunning { process.terminate() }
    }
    var interruption: String? { lock.withLock { reason } }
}

protocol ScriptExecuting: Sendable {
    func execute(_ job: ScriptJob) async -> ScriptResult
}

struct ScriptRunner: ScriptExecuting {
    var executable: URL = Bundle.main.executableURL ?? URL(fileURLWithPath: CommandLine.arguments[0])
    var timeout: TimeInterval = 3

    func execute(_ job: ScriptJob) async -> ScriptResult {
        guard !Task.isCancelled else { return ScriptResult(error: String(localized: "已停止。")) }
        guard job.code.utf8.count <= ScriptWorker.codeLimit else {
            return ScriptResult(error: String(localized: "脚本超过 128 KiB。"))
        }
        guard job.inputSize <= ScriptWorker.outputLimit else {
            return ScriptResult(error: String(localized: "输入超过 4 MiB。"))
        }
        let worker = ScriptProcess()
        return await withTaskCancellationHandler {
            // Pipe reads and waitUntilExit block. Leave Swift's cooperative
            // executor free for UI tasks and for other scripts to cancel.
            await withCheckedContinuation { continuation in
                DispatchQueue.global(qos: .userInitiated).async {
                    continuation.resume(returning: runProcess(worker, job))
                }
            }
        } onCancel: {
            worker.interrupt(String(localized: "已停止。"))
        }
    }
    private func runProcess(_ worker: ScriptProcess, _ job: ScriptJob) -> ScriptResult {
        let process = worker.process
        let incoming = Pipe()
        let outgoing = Pipe()
        let writer = incoming.fileHandleForWriting
        let reader = outgoing.fileHandleForReading
        process.executableURL = executable
        process.arguments = [ScriptWorker.flag]
        process.environment = ["LANG": "en_US.UTF-8"]
        process.currentDirectoryURL = URL(fileURLWithPath: "/")
        process.standardInput = incoming
        process.standardOutput = outgoing
        process.standardError = FileHandle.nullDevice
        _ = fcntl(writer.fileDescriptor, F_SETNOSIGPIPE, 1)
        let timer = DispatchSource.makeTimerSource(queue: .global(qos: .userInitiated))
        timer.schedule(deadline: .now() + timeout)
        timer.setEventHandler { worker.interrupt(String(localized: "脚本超时，已终止运行。")) }
        timer.resume()
        defer {
            timer.cancel()
            try? writer.close()
            try? reader.close()
            if process.isRunning {
                process.terminate()
                process.waitUntilExit()
            }
        }
        do {
            if let message = worker.interruption { return ScriptResult(error: message) }
            let data = try JSONEncoder().encode(job)
            if let message = worker.interruption { return ScriptResult(error: message) }
            try process.run()
            if let message = worker.interruption { return ScriptResult(error: message) }
            try writer.write(contentsOf: data)
            try writer.close()
            var packet = Data()
            while let part = try reader.read(upToCount: 65536), !part.isEmpty {
                packet.append(part)
                if packet.count > ScriptWorker.maximumWireSize { return ScriptResult(error: String(localized: "脚本输出过长。")) }
            }
            process.waitUntilExit()
            if let message = worker.interruption { return ScriptResult(error: message) }
            if process.terminationStatus == ScriptWorker.memoryExit {
                return ScriptResult(error: String(localized: "脚本超出内存限制。"))
            }
            guard process.terminationStatus == 0 else { return ScriptResult(error: String(localized: "脚本进程异常退出。")) }
            return try JSONDecoder().decode(ScriptResult.self, from: packet)
        } catch { return ScriptResult(error: worker.interruption ?? String(localized: "无法运行脚本进程或读取结果。")) }
    }
}
