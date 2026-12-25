// Times a Core ML package forced onto the GPU with MPSGraph (macOS 15), on random input.
// swiftc -O metal_probe.swift -o metal_probe && ./metal_probe <package> paced
import Foundation
import MetalPerformanceShadersGraph
let path = CommandLine.arguments[1], paced = CommandLine.arguments[2] == "paced"
let dev = MTLCreateSystemDefaultDevice()!, q = dev.makeCommandQueue()!
let c = MPSGraphCompilationDescriptor(); c.optimizationLevel = .level0
let t0 = Date()
let exe = MPSGraphExecutable(coreMLPackageAtURL: URL(fileURLWithPath: path), descriptor: c)
let shapes: [[NSNumber]] = path.contains("dpdf") ? [[56436],[1,1,481,2]] : [[1,1,1,32],[1,1,2,32],[1,256],[1,256],[1,256],[1,256],[1,256],[1,2,1,96],[1,2,2,96],[1,64,4,96]]
let feeds = shapes.map { shape -> MPSGraphTensorData in
  let n = shape.reduce(1) { $0 * $1.intValue }
  let b = dev.makeBuffer(length: n * 4, options: .storageModeShared)!
  let p = b.contents().bindMemory(to: Float.self, capacity: n)
  for i in 0..<n { p[i] = Float.random(in: -0.1...0.1) }
  return MPSGraphTensorData(b, shape: shape, dataType: .float32)
}
func cpu() -> Double { var u = rusage(); getrusage(RUSAGE_SELF, &u)
  return Double(u.ru_utime.tv_sec + u.ru_stime.tv_sec) * 1e3 + Double(u.ru_utime.tv_usec + u.ru_stime.tv_usec) / 1e3 }
for _ in 0..<20 { _ = exe.run(with: q, inputs: feeds, results: nil, executionDescriptor: nil) }
let load = Date().timeIntervalSince(t0)
var ms: [Double] = []; let c0 = cpu(), n = 500
for _ in 0..<n { let t = DispatchTime.now().uptimeNanoseconds
  autoreleasepool { _ = exe.run(with: q, inputs: feeds, results: nil, executionDescriptor: nil) }
  let d = Double(DispatchTime.now().uptimeNanoseconds - t) / 1e6; ms.append(d)
  if paced { usleep(UInt32(max(0, 10 - d) * 1000)) } }
let used = (cpu() - c0) / Double(n); ms.sort()
print(String(format: "%@ %@ load %.1fs median %.2f p99 %.2f max %.2f cpu %.2f ms", (path as NSString).lastPathComponent, paced ? "paced" : "back-to-back", load, ms[n/2], ms[n*99/100], ms[n-1], used))
