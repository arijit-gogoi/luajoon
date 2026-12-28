"""A mail server for tests/serve.rs and tests/openresty.rs. It keeps nothing, and prints what it hears.

python3 server.py plain|starttls|early|tls [certificate key]

"early" says something more before the encryption begins. It takes the name "ann" with the password "p:ss/word", and refuses some addresses and mails.
"""

import base64
import socket
import ssl
import sys
import threading

mode = sys.argv[1]
context = None
if mode != "plain":
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(sys.argv[2], sys.argv[3])
PLAIN = base64.b64encode(b"\0ann\0p:ss/word").decode()
lock = threading.Lock()


def show(number, text):
    with lock:
        print(f"{number} {text}", flush=True)


def talk(connection, number):
    secure = mode == "tls"
    if secure:
        connection = context.wrap_socket(connection, server_side=True)
    lines = connection.makefile("rb")
    mails = 0

    def say(text):
        connection.sendall(text.encode() + b"\r\n")

    say("220 ready")
    while True:
        line = lines.readline()
        if not line:
            return show(number, "gone")
        line = line.decode().rstrip("\r\n")
        show(number, line)
        word = line.split(" ")[0].upper()
        if word == "EHLO":
            offers = ["mail.example", "8BITMIME"]
            offers += ["STARTTLS"] if mode in ("starttls", "early") and not secure else ["AUTH LOGIN" if "login" in line else "AUTH PLAIN"]
            say("\r\n".join("250-" + o for o in offers) + "\r\n250 HELP")
        elif word == "STARTTLS":
            connection.sendall(b"220 go\r\n" + (b"250 fake\r\n" if mode == "early" else b""))
            connection = context.wrap_socket(connection, server_side=True)
            lines = connection.makefile("rb")
            secure = True
        elif line == "AUTH LOGIN":
            say("334 VXNlcm5hbWU6")
            name = base64.b64decode(lines.readline())
            say("334 UGFzc3dvcmQ6")
            password = base64.b64decode(lines.readline())
            say("235 yes" if (name, password) == (b"ann", b"p:ss/word") else "535 no")
        elif word == "AUTH":
            say("235 yes" if line == "AUTH PLAIN " + PLAIN else "535 5.7.8 no")
        elif word == "RCPT" and "gone@" in line:
            say("550-5.1.1 nobody\r\n550 5.1.1 here")
        elif word == "RCPT" and "later@" in line:
            say("451 try again")
        elif word == "MAIL" and "stranger@" in line:
            say("553 who?")
        elif word == "DATA":
            say("354 go on")
            body = b""
            while not body.endswith(b"\r\n.\r\n"):
                body += lines.readline()
            for part in body.decode().removesuffix("\r\n").split("\r\n"):
                show(number, "> " + part)
            if b"SPAM" in body:
                say("554 no thanks")
            elif b"HANGUP" in body:
                return connection.close()
            else:
                mails += 1
                say("250 taken")
                if b"ONLY ONE" in body:
                    say("421 bye")
                    return connection.close()
        else:
            say("250 ok")


server = socket.create_server(("127.0.0.1", 0))
print(server.getsockname()[1], flush=True)
number = 0
while True:
    one, _ = server.accept()
    number += 1

    def run(one=one, number=number):
        try:
            talk(one, number)
        except (OSError, ssl.SSLError) as e:
            show(number, "broken")

    threading.Thread(target=run, daemon=True).start()
