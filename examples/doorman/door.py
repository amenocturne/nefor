# Whoever connects can talk, and hears what is said to the door.
import os
import socket
import sys
import threading

path = sys.argv[1]
visitors = []


def listen(visitor):
    visitors.append(visitor)
    for line in visitor.makefile():
        print(line, end="", flush=True)
    visitors.remove(visitor)
    visitor.close()


def let_people_in(door):
    while True:
        visitor, _ = door.accept()
        threading.Thread(target=listen, args=(visitor,), daemon=True).start()


if os.path.exists(path):
    os.unlink(path)
door = socket.create_server(path, family=socket.AF_UNIX)
threading.Thread(target=let_people_in, args=(door,), daemon=True).start()

# When nefor closes, so does the door.
for line in sys.stdin:
    for visitor in visitors:
        visitor.sendall(line.encode())
