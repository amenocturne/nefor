import subprocess

def descendants(pid):
    rows = subprocess.check_output(['/bin/ps', '-ww', '-axo', 'pid=,ppid=,command='], text=True)
    family = {pid: ''}
    for _ in range(10):
        size = len(family)
        for row in rows.splitlines():
            child, parent, command = row.split(maxsplit=2)
            if int(parent) in family:
                family[int(child)] = command
        if len(family) == size:
            break
    return {p: cmd for p, cmd in family.items() if p != pid}
