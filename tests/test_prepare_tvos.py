import plistlib
from pathlib import Path
import sys
import tempfile
import unittest
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import prepare_tvos as tv


class TvPackageTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.work = Path(folder.name)
        self.root = self.work / "system"
        for name in ("sbin/launchd", "System/Library/xpc/launchd.plist",
                     "System/Library/CoreServices/PineBoard.app/PineBoard",
                     "System/Library/Caches/com.apple.dyld/dyld_shared_cache_arm64e"):
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b"fixture")
        self.version = self.root / "System/Library/CoreServices/SystemVersion.plist"
        self.version.write_bytes(plistlib.dumps(dict(ProductName="Apple TVOS",
            ProductVersion="test", ProductBuildVersion="build")))

    def test_stored_image_and_manifest(self):
        for name in (tv.TREE, tv.IMAGE):
            (self.work / name).write_bytes(b"fixture")
        output = self.work / "test.ipsw"
        tv.package(self.work, output, tv.read_manifest(self.root))
        with zipfile.ZipFile(output) as z:
            info = plistlib.loads(z.read("BuildManifest.plist"))
            self.assertEqual(info["ProductBuildVersion"], "build")
            identity = info["BuildIdentities"][0]
            image = identity["Manifest"]["OS"]["Info"]["Path"]
            self.assertEqual(z.getinfo(image).compress_type, zipfile.ZIP_STORED)
            self.assertEqual(z.read("Firmware/all_flash/" + tv.TREE), b"fixture")

    def test_reject_incomplete_system(self):
        (self.root / "sbin/launchd").unlink()
        with self.assertRaisesRegex(ValueError, "launchd"):
            tv.read_manifest(self.root)

    def test_preserve_existing_output(self):
        output = self.work / "local.ipsw"
        output.write_bytes(b"existing")
        with self.assertRaises(ValueError):
            tv.convert(self.version, output, "unused")
        self.assertEqual(output.read_bytes(), b"existing")


if __name__ == "__main__":
    unittest.main()
