#!/usr/bin/env python3
"""companion/hbr/nativestash-hbr.sh against a fake television root (NJ_HBR_ROOT).

The module may be loaded by this script or, since DTS Enabler 2.86.9, by dts_restore_plus. Its
`enabled` parameter is that package's switch for its own lease handling, so on a module this script
did not load, `boot` may only set the three HBR parameters and `remove` must put them back and leave
`enabled` alone (issue #50 follow-up).
"""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parent.parent / 'companion' / 'hbr' / 'nativestash-hbr.sh'
APP = 'io.github.pustal.nativestash'


class Tv:
    """A fake root: the module's /sys files, one opened app sandbox, a PATH whose mknod makes a file."""

    def __init__(self, d: Path):
        self.root = d / 'root'
        self.bin = d / 'bin'
        self.bin.mkdir(parents=True)
        mknod = self.bin / 'mknod'
        mknod.write_text('#!/bin/sh\n: > "$1"\n')
        mknod.chmod(0o755)
        (self.root / 'var/run').mkdir(parents=True)
        (self.root / f'var/palm/jail/{APP}/dev').mkdir(parents=True)
        self.state = self.root / 'var/lib/webosbrew/nativestash-hbr'
        self.state.mkdir(parents=True)
        (self.state / 'nativestash-hbr.sh').write_text(SCRIPT.read_text())
        # The loader stands in for insmod: it creates the module with the parameters of
        # Mokto's build (arc_type included, HBR off, enabled on).
        (self.state / 'earc-route-load.sh').write_text(
            '#!/bin/sh\nP="$NJ_HBR_ROOT/sys/module/earc_route/parameters"\nmkdir -p "$P"\n'
            'for k in es_out es_ch es_rate arc_type; do echo 0 > "$P/$k"; done\necho 1 > "$P/enabled"\n'
            'mkdir -p "$NJ_HBR_ROOT/sys/class/misc/earc_route"\necho 10:53 > "$NJ_HBR_ROOT/sys/class/misc/earc_route/dev"\n')

    def load_dts_enabler_module(self, es_out='0', es_ch='0', es_rate='0'):
        """DTS Enabler's 2.86.9+ build: HBR parameters, no arc_type, `enabled` on."""
        p = self.params
        p.mkdir(parents=True)
        for k, v in (('es_out', es_out), ('es_ch', es_ch), ('es_rate', es_rate), ('enabled', '1')):
            (p / k).write_text(v + '\n')
        misc = self.root / 'sys/class/misc/earc_route'
        misc.mkdir(parents=True)
        (misc / 'dev').write_text('10:121\n')

    @property
    def params(self) -> Path:
        return self.root / 'sys/module/earc_route/parameters'

    def param(self, k: str) -> str:
        return (self.params / k).read_text().strip()

    def run(self, *args: str) -> str:
        env = dict(os.environ, NJ_HBR_ROOT=str(self.root), PATH=f'{self.bin}:{os.environ["PATH"]}')
        r = subprocess.run(['sh', str(SCRIPT), *args], env=env, capture_output=True, text=True, check=False)
        return r.stdout.strip().splitlines()[-1] if r.stdout.strip() else r.stderr.strip()

    def status(self) -> dict:
        env = dict(os.environ, NJ_HBR_ROOT=str(self.root), PATH=f'{self.bin}:{os.environ["PATH"]}')
        out = subprocess.run(['sh', str(SCRIPT), 'status'], env=env, capture_output=True, text=True, check=True).stdout
        return dict(line.split('=', 1) for line in out.splitlines() if '=' in line)


class Installer(unittest.TestCase):
    def setUp(self):
        self._d = tempfile.TemporaryDirectory()
        self.tv = Tv(Path(self._d.name))

    def tearDown(self):
        self._d.cleanup()

    def test_a_write_that_fails_is_refused_with_its_reason(self):
        tv = self.tv
        fake = tv.bin / 'id'  # `install` asks `id -u`
        fake.write_text('#!/bin/sh\necho 0\n')
        fake.chmod(0o755)
        app = Path(self._d.name) / 'app'
        (app / 'hbr').mkdir(parents=True)
        (app / 'hbr/earc_route-4.4.ko').write_text('module')

        # The loader is missing from the download: `cp` fails.
        self.assertIn('hbr: REFUSED: could not copy the module', tv.run('install', str(app)))

        (app / 'hbr/earc-route-load.sh').write_text((tv.state / 'earc-route-load.sh').read_text())
        (app / 'hbr/nativestash-hbr.sh').write_text(SCRIPT.read_text())
        # A file where the state directory goes fails every write under it, for root too.
        shutil.rmtree(tv.state)
        tv.state.write_text('')
        self.assertIn('hbr: REFUSED: could not create', tv.run('install', str(app)))
        tv.load_dts_enabler_module()
        self.assertIn('hbr: REFUSED: could not save the previous HBR settings', tv.run('boot'))
        self.assertEqual(tv.param('es_out'), '0', 'nothing is changed without the saved values')

        tv.state.unlink()
        hook = tv.root / 'var/lib/webosbrew/init.d/nativestash-hbr'
        hook.mkdir(parents=True)  # a directory where the hook goes: it cannot be written
        self.assertEqual(tv.run('install', str(app)), 'hbr: REFUSED: the boot hook could not be written')

    def test_a_module_this_script_loads_is_switched_on_and_off_by_it(self):
        tv = self.tv
        self.assertEqual(tv.run('boot'), 'hbr: active')
        self.assertEqual((tv.param('es_out'), tv.param('es_ch'), tv.param('es_rate'), tv.param('arc_type')),
                         ('1', '8', '192000', '6'))
        self.assertTrue((tv.root / f'var/palm/jail/{APP}/dev/earc_route').exists())
        st = tv.status()
        self.assertEqual((st['owner'], st['hbr'], st['ours']), ('nativestash', '1', '1'))
        self.assertEqual(tv.run('remove'), 'hbr: removed')
        self.assertEqual(tv.param('enabled'), '0', 'our module stays loaded, switched off')
        self.assertFalse((tv.root / f'var/palm/jail/{APP}/dev/earc_route').exists())

    def test_dts_enablers_module_gets_only_the_hbr_settings_and_gets_them_back(self):
        tv = self.tv
        tv.load_dts_enabler_module()
        self.assertEqual(tv.run('boot'), 'hbr: active')
        self.assertEqual((tv.param('es_out'), tv.param('es_ch'), tv.param('es_rate')), ('1', '8', '192000'))
        self.assertFalse((tv.params / 'arc_type').exists(), 'their build has no arc_type; none is created')
        self.assertEqual(tv.param('enabled'), '1')
        st = tv.status()
        self.assertEqual((st['owner'], st['hbr'], st['ours']), ('other', '1', '1'))
        self.assertEqual(tv.run('refresh'), 'hbr: active')
        self.assertEqual(tv.run('remove'), 'hbr: removed')
        self.assertEqual((tv.param('es_out'), tv.param('es_ch'), tv.param('es_rate')), ('0', '0', '0'))
        self.assertEqual(tv.param('enabled'), '1', 'their lease handling is not ours to switch off')

    def test_settings_dts_enabler_already_had_are_the_ones_put_back(self):
        tv = self.tv
        tv.load_dts_enabler_module(es_out='1', es_ch='8', es_rate='96000')
        self.assertEqual(tv.run('boot'), 'hbr: active')
        self.assertEqual(tv.param('es_rate'), '192000')
        self.assertEqual(tv.run('boot'), 'hbr: active', 'a second boot keeps the first saved values')
        tv.run('remove')
        self.assertEqual((tv.param('es_out'), tv.param('es_ch'), tv.param('es_rate')), ('1', '8', '96000'))

    def test_a_loaded_module_without_hbr_settings_is_refused(self):
        tv = self.tv
        tv.params.mkdir(parents=True)
        (tv.params / 'enabled').write_text('1\n')
        self.assertIn('no HBR settings', tv.run('boot'))
        self.assertEqual(tv.param('enabled'), '1')
        self.assertEqual(tv.status()['ours'], '0')


if __name__ == '__main__':
    unittest.main()
