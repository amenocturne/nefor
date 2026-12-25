source "$NEFOR_FLOW_DIR/setup.sh"
nefor exec --one-shot --json --permission-mode yolo 'Check project skill announcements' > skills.json
# The mock says this only after each notice came when it should.
answers skills.json 'contains("Initial skills startup-probe and global-probe")
  and contains("Lead first project-a notice alpha-probe")
  and contains("Lead repeat project-a notice still present exactly once")
  and contains("Worker own project-a notice alpha-probe")
  and contains("Lead first project-b notice beta-probe")
  and contains("Launch project notice absent")
  and contains("Old instruction notices absent")'
