1. Enable Developer Mode on the TV
    Make sure the TV is signed into a Roku account and connected to your local network (same subnet/VLAN as your computer).

    Grab the Roku remote and press this exact button sequence:
        Home (3 times)
        Up (2 times)
        Right, Left, Right, Left, Right

    The Developer Settings screen will pop up. Note the IP address displayed at the top.

    Select Enable installer and restart.

    Read and accept the SDK License Agreement.

    Create a web server password when prompted. The TV will then reboot.


2. Sideload the AppOnce the TV reboots:
On your computer, open a browser and go to http://192.168.1.189
Log in with:Username: rokudev
Password: (the password you just created)
Click Upload, select your app .zip file, and click Install.



# debug
telnet 192.168.1.189 8085