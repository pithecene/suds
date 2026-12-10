// Draws the window's icon at each size of an icon set, for `iconutil` to pack. The Linux
// window's SVG is the one source of the icon, and AppKit reads SVG itself.
//
// Usage: icon <svg> <iconset-directory>

import AppKit

let arguments = CommandLine.arguments
guard arguments.count == 3, let image = NSImage(contentsOfFile: arguments[1]) else {
    FileHandle.standardError.write(Data("usage: icon <svg> <iconset-directory>\n".utf8))
    exit(2)
}
let directory = URL(fileURLWithPath: arguments[2])

for points in [16, 32, 128, 256, 512] {
    for scale in [1, 2] {
        let pixels = points * scale
        guard
            let bitmap = NSBitmapImageRep(
                bitmapDataPlanes: nil, pixelsWide: pixels, pixelsHigh: pixels, bitsPerSample: 8,
                samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
                bytesPerRow: 0, bitsPerPixel: 0)
        else {
            FileHandle.standardError.write(Data("icon: no bitmap of \(pixels) pixels\n".utf8))
            exit(1)
        }
        // The bitmap's size in points sets its density, so the image draws in points.
        bitmap.size = NSSize(width: points, height: points)
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: bitmap)
        image.draw(in: NSRect(x: 0, y: 0, width: points, height: points))
        NSGraphicsContext.restoreGraphicsState()
        let name = scale == 1 ? "icon_\(points)x\(points).png" : "icon_\(points)x\(points)@2x.png"
        guard let png = bitmap.representation(using: .png, properties: [:]) else {
            FileHandle.standardError.write(Data("icon: no PNG for \(name)\n".utf8))
            exit(1)
        }
        try png.write(to: directory.appendingPathComponent(name))
    }
}
