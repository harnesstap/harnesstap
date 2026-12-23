"""Runs a command on a terminal: stdin, stdout and stderr are the same one, as for a person.

usage: pty-run.py <columns> <seconds> <command>...

Prints {output, code, prompted} as JSON. The terminal does not turn "\\n" into "\\r\\n".
A command that says nothing for <seconds>, or that is still there after 30 (a spinner turning
behind the question), waits for an answer: it is killed, `prompted`.
"""
import fcntl, json, os, pty, select, struct, subprocess, sys, termios, time

columns, idle, command = int(sys.argv[1]), float(sys.argv[2]), sys.argv[3:]


master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, columns, 0, 0))
attrs = termios.tcgetattr(slave)
attrs[1] &= ~termios.OPOST
termios.tcsetattr(slave, termios.TCSANOW, attrs)
child = subprocess.Popen(command, stdin=slave, stdout=slave, stderr=slave, start_new_session=True)
os.close(slave)
output, started = b"", time.monotonic()
last, prompted = started, False
while True:
    ready, _, _ = select.select([master], [], [], 0.2)
    if ready:
        try:
            chunk = os.read(master, 65536)
        except OSError:
            chunk = b""
        if not chunk:
            break
        output += chunk
        last = time.monotonic()
    now = time.monotonic()
    if (not ready and now - last > idle) or now - started > 30:
        prompted = True
        os.killpg(child.pid, 9)
        break
code = child.wait()
json.dump({"output": output.decode("utf-8", "replace"), "code": code, "prompted": prompted}, sys.stdout)
