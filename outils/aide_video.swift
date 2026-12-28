// Écrit une suite d'images RGB 24 bits en vidéo H.264 (MP4), avec AVFoundation.
// Utilisé par CStudio sur macOS. Aucune dépendance à installer : tout est livré par macOS.
//
// Usage : configmam-video largeur hauteur images_par_seconde film.rgb sortie.mp4

import AVFoundation
import CoreMedia
import CoreVideo
import Foundation

func die(_ message: String) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(1)
}

let arguments = CommandLine.arguments
guard arguments.count == 6, let width = Int(arguments[1]), let height = Int(arguments[2]),
    let fps = Int32(arguments[3]), width > 0, height > 0, fps > 0
else {
    die("usage : configmam-video largeur hauteur images_par_seconde film.rgb sortie.mp4")
}
let inputPath = arguments[4]
let outputPath = arguments[5]
let inputURL = URL(fileURLWithPath: inputPath)
let outputURL = URL(fileURLWithPath: outputPath)

try? FileManager.default.removeItem(at: outputURL)

let writer: AVAssetWriter
do {
    writer = try AVAssetWriter(outputURL: outputURL, fileType: .mp4)
} catch {
    die("avassetwriter : \(error.localizedDescription)")
}

let bitrate = max(width * height * Int(fps) / 3, 2_000_000)
let settings: [String: Any] = [
    AVVideoCodecKey: AVVideoCodecType.h264,
    AVVideoWidthKey: width,
    AVVideoHeightKey: height,
    AVVideoCompressionPropertiesKey: [
        AVVideoAverageBitRateKey: bitrate,
        AVVideoProfileLevelKey: AVVideoProfileLevelH264HighAutoLevel,
    ],
]
let input = AVAssetWriterInput(mediaType: .video, outputSettings: settings)
input.expectsMediaDataInRealTime = false
let attributes: [String: Any] = [
    kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
    kCVPixelBufferWidthKey as String: width,
    kCVPixelBufferHeightKey as String: height,
    kCVPixelBufferIOSurfacePropertiesKey as String: [:],
]
let adaptor = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: input, sourcePixelBufferAttributes: attributes)
guard writer.canAdd(input) else { die("format vidéo refusé") }
writer.add(input)
guard writer.startWriting() else { die("écriture impossible : \(writer.error?.localizedDescription ?? "inconnue")") }
writer.startSession(atSourceTime: .zero)

let frameBytes = width * height * 3
let handle: FileHandle
do {
    handle = try FileHandle(forReadingFrom: inputURL)
} catch {
    die("images illisibles : \(error.localizedDescription)")
}

var frame = 0
while true {
    let data: Data
    do {
        data = try handle.read(upToCount: frameBytes) ?? Data()
    } catch {
        die("images illisibles : \(error.localizedDescription)")
    }
    if data.count < frameBytes { break }

    var pixelBuffer: CVPixelBuffer?
    let status = CVPixelBufferCreate(kCFAllocatorDefault, width, height, kCVPixelFormatType_32BGRA, attributes as CFDictionary, &pixelBuffer)
    guard status == kCVReturnSuccess, let buffer = pixelBuffer else { die("mémoire vidéo insuffisante") }
    CVPixelBufferLockBaseAddress(buffer, [])
    let base = CVPixelBufferGetBaseAddress(buffer)!
    let stride = CVPixelBufferGetBytesPerRow(buffer)
    data.withUnsafeBytes { raw in
        let source = raw.bindMemory(to: UInt8.self)
        let target = base.assumingMemoryBound(to: UInt8.self)
        for y in 0..<height {
            let row = y * stride
            let from = y * width * 3
            for x in 0..<width {
                let i = from + x * 3
                let o = row + x * 4
                target[o] = source[i + 2]
                target[o + 1] = source[i + 1]
                target[o + 2] = source[i]
                target[o + 3] = 255
            }
        }
    }
    CVPixelBufferUnlockBaseAddress(buffer, [])

    while !input.isReadyForMoreMediaData {
        Thread.sleep(forTimeInterval: 0.005)
    }
    let time = CMTime(value: CMTimeValue(frame), timescale: fps)
    if !adaptor.append(buffer, withPresentationTime: time) {
        die("image \(frame) refusée : \(writer.error?.localizedDescription ?? "inconnue")")
    }
    frame += 1
}

input.markAsFinished()
let done = DispatchSemaphore(value: 0)
writer.finishWriting { done.signal() }
done.wait()
if writer.status == .completed {
    exit(0)
}
die("écriture impossible : \(writer.error?.localizedDescription ?? "inconnue")")
