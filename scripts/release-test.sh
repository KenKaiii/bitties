#!/bin/sh
set -eu
export PYTHONDONTWRITEBYTECODE=1
python3 - <<'PY'
import json, os, shutil, subprocess, sys, tarfile, tempfile, zipfile
from pathlib import Path
sys.path.insert(0, 'scripts')
import release as r


def reject(fn, *args, **kwargs):
    try:
        fn(*args, **kwargs)
    except ValueError:
        return
    raise AssertionError(f'Unexpected success: {fn.__name__}')


sha = 'a' * 40
env = dict(GITHUB_SHA=sha, GITHUB_REF='refs/heads/main', GITHUB_REPOSITORY=r.REPO,
           GITHUB_EVENT_NAME='workflow_dispatch', GITHUB_REF_PROTECTED='true',
           GITHUB_RUN_ID='2', GITHUB_ACTOR='requester', GITHUB_RUN_ATTEMPT='1')
repo = {'full_name': r.REPO}
run = dict(id=1, run_attempt=1, head_branch='main', path='.github/workflows/ci.yml', head_repository=repo,
           head_sha=sha, event='push', status='completed', conclusion='success')
jobs = [dict(name=n, run_attempt=1, conclusion='success') for n in r.JOBS]
responses = {'branches/main': {'commit': {'sha': sha}},
             f'commits/{sha}/pulls': [dict(merged_at='today', merge_commit_sha=sha, base=dict(ref='main', repo=repo),
                                            head={'sha':sha}, number=1, user={'login':'author'})],
             'pulls/1/reviews?per_page=100': [dict(user={'login':'reviewer'}, author_association='OWNER',
                                                   state='APPROVED', commit_id=sha)],
             f'actions/workflows/ci.yml/runs?branch=main&event=push&head_sha={sha}&per_page=1': {'workflow_runs': [run]},
             'actions/runs/1/attempts/1/jobs': dict(total_count=len(jobs), jobs=jobs),
             'actions/runs/2/approvals': []}
query = responses.__getitem__
assert r.gate(env, query) == ('1', '1')
pinned = env | {'CI_RUN': '1', 'CI_ATTEMPT': '1'}
assert r.gate(pinned, query, recheck=True) == ('1', '1')
run['run_attempt'] = 2
reject(r.gate, pinned, query, recheck=True)
run['run_attempt'] = 1
jobs[0]['run_attempt'] = 2
reject(r.gate, pinned, query, recheck=True)
jobs[0]['run_attempt'] = 1
for private, shared, directory in [(0o700, 0o755, True), (0o700, 0o755, False), (0o600, 0o644, False)]:
    reject(r.mac_permissions, 'fixture', private, directory)
    r.mac_permissions('fixture', shared, directory)
reject(r.gate, env | {'GITHUB_REF': 'refs/tags/main'}, query)
reject(r.gate, env | {'GITHUB_EVENT_NAME': 'pull_request'}, query)
reject(r.approval, env, 'release-mac', query)
review = query('pulls/1/reviews?per_page=100')[0]
review['commit_id'] = 'b' * 40
reject(r.gate, env, query)
review['commit_id'] = sha
query('actions/runs/2/approvals').append(dict(state='approved', user={'login':'requester'}, environments=[{'name':'release-mac'}]))
reject(r.approval, env, 'release-mac', query)
query('actions/runs/2/approvals')[0]['user']['login'] = 'independent'
r.approval(env, 'release-mac', query)
reject(r.approval, env, 'release-windows', query)
for key, value in [('conclusion','failure'), ('event','pull_request'), ('head_sha','b'*40)]:
    old = run[key]
    run[key] = value
    reject(r.gate, env, query)
    run[key] = old
jobs[0]['conclusion'] = 'skipped'
reject(r.gate, env, query)
base = Path.cwd()
v = json.loads(Path('package.json').read_bytes())['version']
r.version(v)
reject(r.version, '1.2.3\n')
with tempfile.TemporaryDirectory() as tmp:
    for f in ('package.json', 'Cargo.toml', 'electrobun.config.ts'):
        shutil.copy(f, tmp)
    os.chdir(tmp)
    for f in ('package.json', 'Cargo.toml', 'electrobun.config.ts'):
        text = Path(f).read_text()
        Path(f).write_text(text.replace(v, '200.1.1', 1))
        reject(r.version, v)
        Path(f).write_text(text)
    os.chdir(base)
print('Release guard fixtures passed')
with tempfile.TemporaryDirectory() as tmp:
    os.chdir(tmp)
    for file in ('package.json','Cargo.toml','electrobun.config.ts'):
        shutil.copy(base / file, file)
    package = Path('setup.zip')
    for i, names in enumerate([r.WIN_ENTRIES, r.WIN_ENTRIES[1:], (*r.WIN_ENTRIES, 'extra.exe')]):
        with zipfile.ZipFile(package, 'w') as z:
            for name in names:
                z.writestr(name, b'fixture')
        if i:
            reject(r.extract_setup, package, Path(str(i)))
        else:
            r.extract_setup(package, Path('original'))
            r.win_repack(Path('original'), Path('repacked.zip'))
            r.extract_setup(Path('repacked.zip'), Path('final'))
    subprocess.run(['openssl','req','-newkey','rsa:2048','-nodes','-x509','-days','1','-subj','/CN=Fixture',
                    '-keyout','test.key','-out','test.pem'], check=True, stderr=subprocess.DEVNULL)
    root = Path('transport')
    root.mkdir()
    out = Path('candidate')
    env = dict(RELEASE_VERSION=v, GITHUB_SHA='a'*40, GITHUB_RUN_ID='1', GITHUB_RUN_ATTEMPT='1', CI_RUN='42', CI_ATTEMPT='3',
               HANDOFF_PRIVATE_PEM=Path('test.key').read_text())
    os.environ.update(HANDOFF_CERT_PEM=Path('test.pem').read_text(), GITHUB_OUTPUT='outputs')
    for target, path in r.INSTALLERS.items():
        path.parent.mkdir()
        path.write_bytes(target.encode())
        os.environ['VERIFIED_SHA256'] = '0'*64
        reject(r.seal, target)
        os.environ['VERIFIED_SHA256'] = r.digest(path)
        r.seal(target)
        sealed = Path(target + '.cms')
        env[target.upper() + '_SHA256'] = r.digest(path)
        env[target.upper() + '_SEALED'] = r.digest(sealed)
        env[target.upper() + '_CERT_SHA1'] = 'A'*40
        reject(r.stage, env, root, out)
        sealed.rename(root / sealed)
    (root / 'update.json').write_text('not allowed')
    reject(r.stage, env, root, out)
    (root / 'update.json').rename('update.json')
    reject(r.stage, env | {'MAC_SHA256':'0'*64}, root, out)
    reject(r.stage, env | {'WINDOWS_SEALED':'0'*64}, root, out)
    assert not out.exists()
    r.stage(env, root, out)
    evidence = json.loads((out / 'verification.json').read_bytes())
    assert (evidence['ci'], evidence['ci_attempt']) == ('42', '3')
    r.exact_files(out, [f'Bitties-{v}-macos-arm64.dmg', f'Bitties-{v}-windows-x64.zip','SHA256SUMS','verification.json'])
    for line in (out / 'SHA256SUMS').read_text().splitlines():
        sha, name = line.split('  ')
        assert r.digest(out / name) == sha
    os.chdir(base)
print('Package and staging fixtures passed')

if sys.version_info >= (3, 14):
    from compression import zstd
    with tempfile.TemporaryDirectory() as tmp:
        os.chdir(tmp)
        os.environ['RELEASE_VERSION'] = v
        app = Path('bitties')
        pe = b'MZ' + bytes(58) + (64).to_bytes(4, 'little') + b'PE\0\0\x64\x86'
        for name in r.WIN_CODE:
            path = app / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(pe)
        for f in ('THIRD-PARTY.txt', 'src/mainview/fonts/OFL.txt'):
            path = app / 'Resources/app/views/mainview' / f.removeprefix('src/mainview/')
            path.parent.mkdir(parents=True, exist_ok=True)
            Path(f).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(base / f, f)
            shutil.copy(f, path)
        metadata = dict(name='bitties', identifier='com.bitties.app', channel='stable', hash='fixture')
        version_path = app / 'Resources/version.json'
        reject(r.win_snapshot, app, Path('.'))
        version_path.write_text(json.dumps(metadata | {'version':v}))
        reject(r.win_snapshot, app, Path('.'))
        version_path.write_text(json.dumps(metadata | {'version':v, 'hash':'dev'}))
        r.win_snapshot(app, Path('.'))
        reject(r.win_snapshot, app, Path('.'))
        version_path.write_text(json.dumps(metadata | {'version':v}))
        Path('.installer').mkdir()
        Path(r.SETUP).write_bytes(pe)
        Path(r.WIN_METADATA).write_text(json.dumps(metadata))
        Path('artifacts').mkdir()
        for attempt in (1, 2):
            with tarfile.open('bundle.tar', 'w') as archive:
                archive.add(app)
            tar = Path('bundle.tar')
            checksum = dict(tarSha256=r.digest(tar), tarSize=tar.stat().st_size, hash='fixture')
            Path('artifacts/stable-win-x64-checksum.json').write_text(json.dumps(checksum))
            Path(r.WIN_ARCHIVE).write_bytes(zstd.compress(tar.read_bytes()))
            shutil.copy(r.WIN_ARCHIVE, 'artifacts/stable-win-x64-bitties.tar.zst')
            package = Path(f'{attempt}.zip')
            r.win_repack(Path('.'), package)
            if attempt == 1:
                r.win_inspect(package, Path('good'), Path('.'))
                (app / 'bin/main.exe').write_bytes(pe + b'tampering')
            else:
                reject(r.win_inspect, package, Path('bad'), Path('.'))
        os.chdir(base)
    print('Extracted Windows payload and postBuild tamper fixtures passed')
PY

if env -i PATH="$PATH" bash scripts/release-macos.sh sign 2>/dev/null; then
    echo 'Signing accepted missing credentials' >&2
    exit 1
fi
if [ "$(uname -s)" = Darwin ]; then
    fixture=$(mktemp -d)
    trap 'rm -rf -- "$fixture"' EXIT
    cp /usr/bin/true "$fixture/unrelated"
    codesign --verify --strict "$fixture/unrelated"
    if MAC_TEAM_ID=AAAAAAAAAA ELECTROBUN_DEVELOPER_ID=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA \
        bash scripts/release-macos.sh verify "$fixture/unrelated" 2>"$fixture/error"; then
        echo 'Unexpected Apple signer accepted' >&2
        exit 1
    fi
    grep -q 'failed to satisfy specified code requirement' "$fixture/error" || { cat "$fixture/error" >&2; exit 1; }
fi
