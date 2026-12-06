import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { once } from 'node:events';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:net';
import { join } from 'node:path';
import { setTimeout as pause } from 'node:timers/promises';
import type { PrepareGateway } from './gateway-fixture.ts';

async function loopbackPort() {
  const listener = createServer();
  listener.listen(0, '127.0.0.1');
  await once(listener, 'listening');
  const address = listener.address();
  assert.ok(address && typeof address !== 'string');
  await new Promise<void>((resolve, reject) => listener.close(error => error ? reject(error) : resolve()));
  return address.port;
}

export async function startLoopbackSsh({ root, env, start }: Parameters<PrepareGateway>[0]) {
  assert.equal(process.platform, 'linux', 'The fixture requires Linux user, PID and mount namespaces');
  assert.notEqual(process.getuid?.(), 0, 'Run the loopback SSH fixture without host root');
  const exe = (name: string) => execFileSync('/bin/sh', ['-c', `command -v ${name}`], { encoding: 'utf8' }).trim();
  const sshd = exe('sshd'), ssh = exe('ssh');
  const empty = join(root, 'sshd-empty'), shadow = join(root, 'shadow');
  await mkdir(empty, { mode: 0o755 });
  await writeFile(shadow, 'root:x:20400:0:99999:7:::\n', { mode: 0o600 });
  const hostKey = join(root, 'hostkey'), clientKey = join(root, 'clientkey'), badKey = join(root, 'badkey');
  for (const key of [hostKey, clientKey, badKey]) {
    execFileSync('ssh-keygen', ['-q', '-t', 'ed25519', '-N', '', '-f', key], { timeout: 3000 });
  }
  const authorized = join(root, 'authorized_keys'), known = join(root, 'known_hosts'), unknown = join(root, 'unknown_hosts');
  await writeFile(authorized, await readFile(`${clientKey}.pub`), { mode: 0o600 });
  await writeFile(unknown, '', { mode: 0o600 });
  const clientConfig = join(root, 'ssh_config');
  const ports = new Map<string, number>();
  for (const alias of ['beardr-loopback', 'beardr-no-stream']) {
    let port = await loopbackPort();
    while ([...ports.values()].includes(port)) port = await loopbackPort();
    ports.set(alias, port);
  }
  const hostKeyPublic = (await readFile(`${hostKey}.pub`, 'utf8')).trim();
  await writeFile(known, [...ports.values()].map(port => `[127.0.0.1]:${port} ${hostKeyPublic}\n`).join(''), { mode: 0o600 });
  let client = `Host beardr-no-auth\n IdentityFile ${badKey}\nHost beardr-unknown-key\n UserKnownHostsFile ${unknown}\n`;
  client += `Host beardr-loopback beardr-loopback-updated beardr-no-auth beardr-unknown-key\n Port ${ports.get('beardr-loopback')}\n`;
  client += `Host beardr-no-stream\n Port ${ports.get('beardr-no-stream')}\n`;
  client += `Host *\n HostName 127.0.0.1\n User root\n UserKnownHostsFile ${known}\n GlobalKnownHostsFile /dev/null\n StrictHostKeyChecking yes\n IdentityAgent none\n IdentitiesOnly yes\n BatchMode yes\n ConnectTimeout 1\n`;
  // IdentityFile is cumulative, unlike UserKnownHostsFile; never add the valid key to the bad-auth alias.
  client += `Host * !beardr-no-auth\n IdentityFile ${clientKey}\n`;
  await writeFile(clientConfig, client, { mode: 0o600 });
  const shellQuote = (value: string) => `'${value.replaceAll("'", "'\\''")}'`;
  await writeFile(join(root, 'ssh'), `#!/bin/sh\nexec ${shellQuote(ssh)} -F ${shellQuote(clientConfig)} "$@"\n`, { mode: 0o700 });
  for (const [alias, port] of ports) {
    const config = join(root, `${alias}.sshd`);
    await writeFile(config, `ListenAddress 127.0.0.1\nPort ${port}\nHostKey ${hostKey}\nPidFile ${root}/${alias}.pid\nAuthorizedKeysFile ${authorized}\nStrictModes no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\nUsePAM no\nAllowUsers root\nPermitRootLogin prohibit-password\nAllowTcpForwarding local\nAllowStreamLocalForwarding ${alias === 'beardr-no-stream' ? 'no' : 'local'}\nPermitUserRC no\nPrintMotd no\nSetEnv ${['HOME', 'PATH', 'XDG_CONFIG_HOME', 'XDG_STATE_HOME', 'XDG_RUNTIME_DIR', 'HERDR_CONFIG_PATH'].map(key => `${key}=${env[key]}`).join(' ')}\n`);
    // Namespace root is the calling user, not host root. A private PID namespace
    // also stops sshd's forked sessions when the fixture kills the supervisor.
    const child = start(alias, 'unshare', ['--map-auto', '--map-root-user', '--mount', '--pid', '--fork', '--kill-child', '--mount-proc', '/bin/sh', '-ec',
      'exec 9< "$5"; mount -t tmpfs -o mode=1777 tmpfs /tmp; mkdir "$5"; ' +
      'mount -c --bind "/proc/$$/fd/9" "$5"; exec 9<&-; ' +
      'mount --bind "$1" /usr/share/empty.sshd; mount --bind "$1" /etc/ssh; mount --bind "$2" /etc/shadow; ' +
      'mount -t devpts -o newinstance,ptmxmode=0666,mode=0620,gid=5 devpts /dev/pts; ' +
      'mount --bind /dev/pts/ptmx /dev/ptmx; exec "$3" -D -e -f "$4"',
      'fixture-sshd', empty, shadow, sshd, config, root]);
    let ready = false;
    for (let i = 0; i < 40 && child.exitCode === null && child.signalCode === null; i++) {
      try {
        ready = execFileSync(ssh, ['-F', clientConfig, alias, 'printf SSH_READY'], { timeout: 1200, encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }) === 'SSH_READY';
      } catch { /* Wait for the fixture listener. */ }
      if (ready) break;
      await pause(100);
    }
    assert.ok(ready, `Temporary SSH daemon did not accept the fixture key; inspect ${alias}.log`);
  }
}
