# Whoever connects can talk, and hears the room.
import os, socket, sys, threading

path = "/tmp/room.sock"
if os.path.exists(path): os.unlink(path)
door = socket.create_server(path, family=socket.AF_UNIX)
visitors = []

def listen(visitor):
    visitors.append(visitor)
    for line in visitor.makefile(): print(line, end="", flush=True)
    visitors.remove(visitor); visitor.close()

def let_in():
    while True: threading.Thread(target=listen, args=(door.accept()[0],), daemon=True).start()

threading.Thread(target=let_in, daemon=True).start()
for line in sys.stdin:  # the room speaks; when it closes, so does the door
    for visitor in visitors: visitor.sendall(line.encode())
