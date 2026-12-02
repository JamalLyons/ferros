import Foundation

/// Output of a finished child process.
struct Output {
    let status: Int32
    let stdout: String
    let stderr: String

    var ok: Bool { status == 0 }
    var text: String { stdout.trimmingCharacters(in: .whitespacesAndNewlines) }
}

/// Runs `executable args...` found on `PATH` and waits for it.
@discardableResult
func run(_ executable: String, _ args: [String]) -> Output {
    let process = Process()
    process.executableURL = URL(fileURLWithPath: "/usr/bin/env")
    process.arguments = [executable] + args
    let out = Pipe()
    let err = Pipe()
    process.standardOutput = out
    process.standardError = err
    process.standardInput = FileHandle.nullDevice
    do {
        try process.run()
    } catch {
        return Output(status: 127, stdout: "", stderr: "\(executable): \(error)")
    }
    // Read both pipes before waiting so a large output cannot fill a pipe and block.
    var outData = Data()
    var errData = Data()
    let group = DispatchGroup()
    group.enter()
    DispatchQueue.global().async {
        errData = err.fileHandleForReading.readDataToEndOfFile()
        group.leave()
    }
    outData = out.fileHandleForReading.readDataToEndOfFile()
    group.wait()
    process.waitUntilExit()
    return Output(
        status: process.terminationStatus,
        stdout: String(decoding: outData, as: UTF8.self),
        stderr: String(decoding: errData, as: UTF8.self)
    )
}

/// `git -C repo args...`.
@discardableResult
func git(_ repo: String, _ args: String...) -> Output {
    run("git", ["-C", repo] + args)
}

func warn(_ message: String) {
    FileHandle.standardError.write(Data((message + "\n").utf8))
}
