-- This doorman knows one word.
return function(said, decide)
  if said:lower():match("swordfish") then
    decide(true, "Come in.")
  else
    decide(false, "What's the password?")
  end
end
