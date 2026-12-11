-- SortWhale for the Mac. Opening it starts the program on your database copy and opens the page in
-- Safari; quitting it (Cmd-Q, or Quit in the Dock) stops the program.
-- The copy and the program's log live in ~/SortWhale-copy. Nothing here touches your files.
property pageURL : ""

on dataFolder()
	return (POSIX path of (path to home folder)) & "SortWhale-copy/"
end dataDir

on pidOfServer()
	set pidFile to my dataFolder() & "server.pid"
	try
		set pid to do shell script "cat " & quoted form of pidFile & " 2>/dev/null"
		-- only if that number is still our program, not another that reused it
		set program to do shell script "ps -p " & pid & " -o comm= 2>/dev/null || true"
		if program contains "sortwhale" then return pid
	end try
	return ""
end pidOfServer

on openPage()
	if pageURL is "" then return
	-- through the shell, so macOS has no permission to ask about
	do shell script "open -a Safari " & quoted form of pageURL
end openPage

on run
	set dataDir to my dataFolder()
	set programPath to (POSIX path of (path to me)) & "Contents/Resources/sortwhale"
	set dbPath to dataDir & "index.db"
	do shell script "mkdir -p " & quoted form of dataDir

	-- the database copy
	if (do shell script "test -s " & quoted form of dbPath & " && echo yes || echo no") is "no" then
		display dialog "SortWhale needs a copy of your index. Choose the database file (a .db, or a .bak from the server's state folder)." buttons {"Quit", "Choose…"} default button "Choose…" with title "SortWhale"
		if button returned of result is "Quit" then quit
		set chosen to POSIX path of (choose file with prompt "Choose the database copy")
		do shell script "cp " & quoted form of chosen & " " & quoted form of dbPath
	end if

	-- already running (opened twice): just show the page again
	if my pidOfServer() is not "" then
		try
			set pageURL to do shell script "grep -m1 '^Open ' " & quoted form of (dataDir & "server.log") & " | sed 's/^Open //'"
		end try
		my openPage()
		return 5
	end if

	do shell script "PATH=/opt/homebrew/bin:/usr/local/bin:$PATH nohup " & quoted form of programPath & " serve " & quoted form of dbPath & " --port 0 > " & quoted form of (dataDir & "server.log") & " 2>&1 < /dev/null & echo $! > " & quoted form of (dataDir & "server.pid")

	-- wait for the address it prints
	repeat 120 times
		try
			set pageURL to do shell script "grep -m1 '^Open ' " & quoted form of (dataDir & "server.log") & " | sed 's/^Open //'"
		end try
		if pageURL is not "" then exit repeat
		if my pidOfServer() is "" then exit repeat
		delay 0.5
	end repeat

	if pageURL is "" then
		set said to do shell script "tail -n 6 " & quoted form of (dataDir & "server.log") & " 2>/dev/null || true"
		display dialog "SortWhale did not start." & return & return & said buttons {"Quit"} default button "Quit" with title "SortWhale" with icon stop
		quit
		return
	end if
	my openPage()
	return 5
end run

-- the Dock icon was clicked again: show the page
on reopen
	my openPage()
end reopen

-- every few seconds: if the program stopped by itself, say so
on idle
	if my pidOfServer() is "" and pageURL is not "" then
		set pageURL to ""
		display dialog "SortWhale stopped. Its log is in ~/SortWhale-copy/server.log." buttons {"Quit"} default button "Quit" with title "SortWhale" with icon caution
		quit
	end if
	return 5
end idle

on quit
	set pid to my pidOfServer()
	if pid is not "" then
		-- a clean stop first, a hard one only if it does not leave
		do shell script "kill " & pid & " 2>/dev/null; for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do kill -0 " & pid & " 2>/dev/null || exit 0; sleep 0.5; done; kill -9 " & pid & " 2>/dev/null; exit 0"
	end if
	continue quit
end quit
