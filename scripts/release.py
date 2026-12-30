import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import zipfile


REPO = 'KenKaiii/bitties'
JOBS = {'ci (ubuntu-latest)', 'ci (macos-26)', 'windows'}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def version(expected):
    require(re.fullmatch(r'(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)', expected, re.ASCII), 'Invalid version')
    config = Path('electrobun.config.ts').read_text()
    app = re.findall(r'^\s*app:\s*\{([^{}]*)\}', config, re.M)
    require(len(app) == 1 and re.findall(r'^\s*version:\s*"([^"]+)",?\s*$', app[0], re.M) == [expected],
            'Unexpected electrobun.config.ts app.version')
    require(json.loads(Path('package.json').read_bytes())['version'] == expected, 'package.json mismatch')
    require(tomllib.loads(Path('Cargo.toml').read_text())['package']['version'] == expected, 'Cargo.toml mismatch')


def api(endpoint):
    return json.loads(subprocess.check_output(['gh', 'api', f'repos/{REPO}/{endpoint}']))


def gate(env, query=api, *, recheck=False):
    sha = env['GITHUB_SHA']
    require(env['GITHUB_EVENT_NAME'] == 'workflow_dispatch' and env['GITHUB_REPOSITORY'] == REPO
            and env['GITHUB_REF'] == 'refs/heads/main' and env['GITHUB_REF_PROTECTED'] == 'true'
            and re.fullmatch('[a-f0-9]{40}', sha), 'Only protected main dispatches are allowed')
    require(query('branches/main')['commit']['sha'] == sha, 'Stale main')
    pulls = query(f'commits/{sha}/pulls')
    merged = [p for p in pulls if p['merged_at'] and p['merge_commit_sha'] == sha
              and p['base']['ref'] == 'main' and p['base']['repo']['full_name'] == REPO]
    require(len(merged) == 1, 'Not a main PR merge')
    pr = merged[0]
    reviews = query(f"pulls/{pr['number']}/reviews?per_page=100")
    require(len(reviews) < 100, 'Review list may be incomplete')
    decisions = {}
    for review in reviews:
        if review['state'] != 'COMMENTED':
            decisions[review['user']['login']] = review
    require(any(login != pr['user']['login'] and r['state'] == 'APPROVED'
                and r['author_association'] in ('OWNER', 'MEMBER', 'COLLABORATOR')
                and r['commit_id'] == pr['head']['sha'] for login, r in decisions.items()),
            'Independent maintainer approval of the final PR head required')
    runs = query(f'actions/workflows/ci.yml/runs?branch=main&event=push&head_sha={sha}&per_page=1')['workflow_runs']
    require(len(runs) == 1, 'Missing main CI')
    run = runs[0]
    require(run['head_repository']['full_name'] == REPO and run['head_sha'] == sha
            and run['head_branch'] == 'main' and run['path'] == '.github/workflows/ci.yml'
            and run['event'] == 'push' and run['status'] == 'completed' and run['conclusion'] == 'success',
            'Need successful push CI on the exact SHA')
    ci, attempt = str(run['id']), str(run['run_attempt'])
    if recheck:
        require((ci, attempt) == (env['CI_RUN'], env['CI_ATTEMPT']), 'CI run or attempt changed')
    jobs = query(f'actions/runs/{ci}/attempts/{attempt}/jobs')
    require(jobs['total_count'] == len(JOBS) and {j['name'] for j in jobs['jobs']} == JOBS
            and all(j['conclusion'] == 'success' and str(j['run_attempt']) == attempt for j in jobs['jobs']),
            'Missing, skipped, failed or stale CI jobs')
    return ci, attempt


def approval(env, name, query=api):
    require(env['GITHUB_RUN_ATTEMPT'] == '1', 'Dispatch a new run for fresh approvals')
    reviews = query(f"actions/runs/{env['GITHUB_RUN_ID']}/approvals")
    require(any(r['state'] == 'approved' and r['user']['login'] != env['GITHUB_ACTOR']
                and any(e['name'] == name for e in r['environments']) for r in reviews),
            'Independent environment approval required')


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def exact_files(root, names):
    require(root.is_dir() and not root.is_symlink() and {p.name for p in root.iterdir()} == set(names),
            f'Unexpected or missing files in {root}')
    for path in root.iterdir():
        require(not path.is_symlink() and path.is_file() and path.stat().st_size, f'Invalid file: {path.name}')


def inventory(target):
    root = Path('artifacts')
    mac = target == 'macos-arm64'
    prefix = 'stable-' + target + '-'
    bundle = prefix + ('bitties.app.tar.zst' if mac else 'bitties.tar.zst')
    installer = 'macos-arm64-bitties.dmg' if mac else 'win-x64-bitties-Setup.zip'
    update = prefix + 'update.json'
    checksum = prefix + 'checksum.json'
    for path in sorted(root.iterdir()):
        print('Inventory:', repr(path.name), path.lstat().st_size)
    exact_files(root, [installer, bundle, update, checksum])
    info = json.loads((root / update).read_bytes())
    require(info['version'] == os.environ['RELEASE_VERSION'] and info['identifier'] == 'com.bitties.app'
            and info['channel'] == 'stable' and info['artifact']['file'] == bundle
            and info['platform'] + '-' + info['arch'] == target
            and info['hash'] == json.loads((root / checksum).read_bytes())['hash'], 'Wrong package metadata')


def mac_permissions(name, mode, directory):
    required = 0o005 if directory or mode & 0o100 else 0o004
    require(mode & required == required, f'App inaccessible to other accounts: {name}')


def unpack(target, archive, destination):
    prefix = Path('artifacts') / ('stable-' + target + '-checksum.json')
    checksum = json.loads(prefix.read_bytes())
    require(destination.is_dir() and not any(destination.iterdir()), 'Expected empty extraction directory')
    from compression import zstd
    with zstd.open(archive, 'rb') as stream:
        require(hashlib.file_digest(stream, 'sha256').hexdigest() == checksum['tarSha256']
                and stream.tell() == checksum['tarSize'], 'Compressed payload changed')
    mac = target == 'macos-arm64'
    name = 'bitties.app' if mac else 'bitties'
    seen = set()
    with tarfile.open(archive, 'r:zst') as tar:
        for item in tar:
            key = item.name.casefold()
            require((item.isfile() or item.isdir()) and key not in seen and item.name.split('/')[0] == name
                    and not any(x in ('', '.', '..') or x.endswith((' ', '.')) for x in item.name.split('/'))
                    and ':' not in key and chr(92) not in key, 'Unsafe archive entry')
            if mac:
                mac_permissions(item.name, item.mode, item.isdir())
            seen.add(key)
            tar.extract(item, destination, filter='data')
    resources = destination / name / ('Contents/Resources' if mac else 'Resources')
    check_metadata(resources / 'version.json', checksum['hash'], True)
    for file in ['THIRD-PARTY.txt', 'src/mainview/fonts/OFL.txt']:
        require((resources / 'app/views/mainview' / file.removeprefix('src/mainview/')).read_bytes()
                == Path(file).read_bytes(), 'Missing or changed notices')


def check_metadata(path, expected, payload=False):
    data = json.loads(path.read_bytes())
    require(data['identifier'] == 'com.bitties.app' and data['name'] == 'bitties' and data['channel'] == 'stable'
            and data['hash'] == expected and (not payload or data['version'] == os.environ['RELEASE_VERSION']),
            'Wrong embedded app metadata')


def descriptions():
    helper = plistlib.loads(Path('src/dictation/Info.plist').read_bytes())
    return {key: helper[key] for key in ('NSMicrophoneUsageDescription', 'NSAudioCaptureUsageDescription')} | {
        'NSAppleEventsUsageDescription': 'Bitties reads page styles or text when you request it, and controls System Events to change appearance.'}


def mac_plist():
    contents = Path(os.environ['ELECTROBUN_BUILD_DIR']) / 'bitties.app/Contents'
    require(not (contents / '_CodeSignature').exists(), 'Refusing to alter signed app')
    info = contents / 'Info.plist'
    info.write_bytes(plistlib.dumps(plistlib.loads(info.read_bytes()) | descriptions()))


def mac_payload(wrapper, destination):
    for path in (wrapper, *wrapper.rglob('*')):
        mac_permissions(path.name, path.stat().st_mode, path.is_dir())
    resources = wrapper / 'Contents/Resources'
    root = Path('artifacts')
    key = json.loads((root / 'stable-macos-arm64-checksum.json').read_bytes())['hash']
    require(re.fullmatch('[a-z0-9]+', key), 'Invalid wrapper hash')
    check_metadata(resources / 'metadata.json', key)
    archive = resources / (key + '.tar.zst')
    require(list(resources.glob('*.tar.zst')) == [archive] and not archive.is_symlink()
            and digest(archive) == digest(root / 'stable-macos-arm64-bitties.app.tar.zst'), 'Wrong wrapper payload')
    unpack('macos-arm64', archive, destination)
    app = destination / 'bitties.app'
    for bundle in [wrapper, app]:
        info = plistlib.loads((bundle / 'Contents/Info.plist').read_bytes())
        required = descriptions() | dict(CFBundleIdentifier='com.bitties.app', CFBundleExecutable='launcher',
                                         CFBundleVersion=os.environ['RELEASE_VERSION'])
        require(required.items() <= info.items(), 'Missing or wrong usage descriptions or app identity')
    helpers = list(Path('build/stable-macos-arm64/rust-target/aarch64-apple-darwin/release/build').glob(
        'bitties-*/out/dictation-helper'))
    require(len(helpers) == 1, 'Expected one freshly built helper')
    helper = helpers[0].read_bytes()
    main = (app / 'Contents/MacOS/main').read_bytes()
    require(Path('src/dictation/Info.plist').read_bytes() in helper and main.count(helper) == 1,
            'Embedded helper or permission plist mismatch')
    (destination / 'dictation-helper').write_bytes(helper)
    (destination / 'dictation-helper').chmod(0o700)


SETUP = 'bitties-Setup.exe'
WIN_METADATA = '.installer/bitties-Setup.metadata.json'
WIN_ARCHIVE = '.installer/bitties-Setup.tar.zst'
WIN_ENTRIES = (SETUP, WIN_METADATA, WIN_ARCHIVE)
WIN_CODE = {'bin/main.exe', 'bin/launcher.exe', 'bin/bspatch.exe', 'bin/zig-zstd.exe',
            'bin/ElectrobunCore.dll', 'bin/libNativeWrapper.dll', 'bin/libasar.dll', 'Resources/uninstall'}


def pe_x64(path):
    with path.open('rb') as file:
        require(file.read(2) == b'MZ', 'Not a PE executable')
        file.seek(60)
        file.seek(int.from_bytes(file.read(4), 'little'))
        require(file.read(6) == b'PE\x00\x00\x64\x86', 'Expected Windows x64')


def win_files(root):
    result = {}
    binaries = set()
    for path in sorted(root.rglob('*')):
        require(not path.is_symlink() and not path.is_junction(), 'Unexpected link')
        if path.is_dir():
            continue
        name = path.relative_to(root).as_posix()
        with path.open('rb') as stream:
            if stream.read(2) == b'MZ' or path.suffix.lower() in ('.exe', '.dll'):
                binaries.add(name)
                pe_x64(path)
        result[name] = digest(path)
    require(binaries == WIN_CODE, f'Native executable inventory mismatch: {sorted(binaries ^ WIN_CODE)}')
    return result


def win_preflight(root, work):
    # Hutch writes provisional metadata before postBuild and finalizes it before compression.
    require(not (work / 'before.json').exists(), 'Duplicate postBuild hook')
    metadata = root / 'Resources/version.json'
    require(metadata.is_file() and not metadata.is_symlink(), 'Missing provisional version metadata')
    check_metadata(metadata, 'dev', True)
    files = win_files(root)
    del files['Resources/version.json']
    return files


def win_snapshot(root, work):
    files = win_preflight(root, work)
    (work / 'before.json').write_text(json.dumps(files))


def extract_setup(source, folder):
    folder.mkdir()
    with zipfile.ZipFile(source) as package:
        names = [i.filename.replace(chr(92), '/') for i in package.infolist()]
        print('Installer contents:', repr(names))
        require(len(names) == len(set(names)) and set(names) - {'.installer/'} == set(WIN_ENTRIES),
                'Unexpected or missing ZIP entries')
        for info, name in zip(package.infolist(), names):
            if name == '.installer/':
                require(info.file_size == 0, 'Unexpected directory contents')
                continue
            dest = folder / name
            dest.parent.mkdir(exist_ok=True)
            dest.write_bytes(package.read(info))


def win_inspect(source, folder, work):
    extract_setup(source, folder)
    pe_x64(folder / SETUP)
    root = Path('artifacts')
    archive = folder / WIN_ARCHIVE
    require(digest(archive) == digest(root / 'stable-win-x64-bitties.tar.zst'), 'Wrong Windows sidecar')
    key = json.loads((root / 'stable-win-x64-checksum.json').read_bytes())['hash']
    require(key and key != 'dev', 'Windows package metadata was not finalized')
    check_metadata(folder / WIN_METADATA, key)
    payload = folder / 'decoded'
    payload.mkdir()
    unpack('win-x64', archive, payload)
    actual = win_files(payload / 'bitties')
    del actual['Resources/version.json']
    require(actual == json.loads((work / 'before.json').read_bytes()), 'Payload changed after postBuild')


def win_repack(folder, output):
    with zipfile.ZipFile(output, mode='x', compression=zipfile.ZIP_DEFLATED) as package:
        for name in WIN_ENTRIES:
            package.write(folder / name, name)


INSTALLERS = {'mac': Path('artifacts/macos-arm64-bitties.dmg'), 'windows': Path('dist/windows-x64.zip')}


def seal(target):
    source = INSTALLERS[target]
    require(source.is_file() and not source.is_symlink() and source.stat().st_size, 'Expected installer')
    expected = os.environ['VERIFIED_SHA256'].lower()
    require(digest(source) == expected, 'Installer changed since verification')
    # Only the independently approved staging job can open the native handoffs.
    output = Path(f'{target}.cms')
    with tempfile.TemporaryDirectory() as tmp:
        recipient = Path(tmp) / 'recipient.pem'
        recipient.write_text(os.environ['HANDOFF_CERT_PEM'])
        subprocess.run(['openssl', 'cms', '-encrypt', '-binary', '-aes256', '-outform', 'DER',
                        '-in', source, '-out', output, recipient], check=True)
    with open(os.environ['GITHUB_OUTPUT'], 'a') as out:
        print('sealed=' + digest(output), file=out)


def stage(env, transport, output):
    exact_files(transport, [f'{name}.cms' for name in INSTALLERS])
    v = env['RELEASE_VERSION']
    version(v)
    require(env['GITHUB_RUN_ATTEMPT'] == '1' and re.fullmatch('[a-f0-9]{40}', env['GITHUB_SHA'])
            and env['CI_RUN'].isdigit() and env['CI_ATTEMPT'].isdigit() and env['GITHUB_RUN_ID'].isdigit(),
            'Invalid run identity')
    evidence = dict(repository=REPO, commit=env['GITHUB_SHA'], version=v, ci=env['CI_RUN'], ci_attempt=env['CI_ATTEMPT'],
                    release_run=env['GITHUB_RUN_ID'], installed_tests='pending', publication='on hold')
    with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
        work = Path(tmp)
        key = work / 'handoff.pem'
        key.write_text(env['HANDOFF_PRIVATE_PEM'])
        files = work / 'candidate'
        files.mkdir()
        hashes = {}
        for target, suffix in [('mac', 'macos-arm64.dmg'), ('windows', 'windows-x64.zip')]:
            prefix = target.upper()
            fingerprint = env[prefix + '_CERT_SHA1']
            require(re.fullmatch('[a-fA-F0-9]{40}', fingerprint), 'Missing signer evidence')
            encrypted = transport / f'{target}.cms'
            require(digest(encrypted) == env[prefix + '_SEALED'], 'Wrong handoff from native job')
            name = f'Bitties-{v}-{suffix}'
            subprocess.run(['openssl', 'cms', '-decrypt', '-binary', '-inform', 'DER', '-inkey', key,
                            '-in', encrypted, '-out', files / name], check=True, stdin=subprocess.DEVNULL)
            hashes[name] = env[prefix + '_SHA256'].lower()
            require(digest(files / name) == hashes[name], 'Installer hash changed')
            evidence[target] = dict(installer=name, sha256=hashes[name], certificate_sha1=fingerprint,
                                    verified=('Developer ID, runtime, helper, stapled apps and DMG, Gatekeeper'
                                              if target == 'mac' else 'Timestamped Authenticode: setup and payload'))
        report = 'verification.json'
        (files / report).write_text(json.dumps(evidence, indent=2) + '\n')
        hashes[report] = digest(files / report)
        (files / 'SHA256SUMS').write_text(''.join(f'{sha}  {name}\n' for name, sha in hashes.items()))
        exact_files(files, [*hashes, 'SHA256SUMS'])
        for name, expected in hashes.items():
            require(digest(files / name) == expected, 'Staged file changed')
        require(not output.exists() and not output.is_symlink(), 'Staging directory already exists')
        files.rename(output)


def main(args):
    env = os.environ
    version(env['RELEASE_VERSION'])
    match args:
        case ['gate'] | ['approve', _]:
            require(subprocess.check_output(['git', 'rev-parse', 'HEAD'], text=True).strip() == env['GITHUB_SHA'],
                    'Wrong checkout')
            ci, attempt = gate(env, recheck=args[0] == 'approve')
            print('Verified main CI:', ci, 'attempt', attempt)
            if args[0] == 'gate':
                with open(env['GITHUB_OUTPUT'], 'a') as out:
                    print('ci=' + ci, file=out)
                    print('ci_attempt=' + attempt, file=out)
            else:
                approval(env, args[1])
        case ['seal', target] if target in INSTALLERS:
            seal(target)
        case ['stage']:
            stage(env, Path('transport'), Path('candidate'))
        case ['win-preflight', root, work]:
            win_preflight(Path(root), Path(work))
        case ['win-snapshot', root, work]:
            win_snapshot(Path(root), Path(work))
        case ['win-inspect', source, folder, work]:
            win_inspect(Path(source), Path(folder), Path(work))
        case ['win-repack', folder, output]:
            win_repack(Path(folder), Path(output))
        case ['mac-plist']:
            mac_plist()
        case ['mac-payload', wrapper, out]:
            mac_payload(Path(wrapper), Path(out))
        case ['toolchain']:
            d = json.loads(Path('.hutch/devkit/projection.json').read_bytes())
            target = 'macos-arm64' if sys.platform == 'darwin' else 'win-x64'
            require(d['product']['version'] == '2.0.7' and d['target']['os'] + '-' + d['target']['arch'] == target,
                    'Wrong native devkit')
            require(not Path('build').exists() and not Path('artifacts').exists(), 'Need fresh workspace')
        case ['inventory', target] if target in ('macos-arm64', 'win-x64'):
            inventory(target)
        case _:
            raise ValueError('Unknown release operation')


if __name__ == '__main__':
    main(sys.argv[1:])
