# The tools

Rendered by `cargo test -p partitur-core --test prompts`. Never edit this file: change the text under `prompts/`, run the test and copy `target/prompts/tools.md` over it.

## propose_children

Offered to: orchestrator. It loads at the start.

Description:

````text
proposes one child session per entry. The proposal is shown to the user for approval; end your turn after calling it. You are woken with the started children and their session ids, or with the rejection and the user's note. base suggests the branch a new branch starts from. Settings you leave out follow your own; the user can change every one on the card.

Backends you may suggest: claude.
````

Input schema:

````json
{
  "properties": {
    "children": {
      "items": {
        "properties": {
          "backend": {
            "description": "A backend name from Partitur's configuration; a suggestion the user can change",
            "type": "string"
          },
          "base": {
            "description": "A local branch a new branch starts from",
            "type": "string"
          },
          "branch": {
            "description": "Which branch the session works on",
            "oneOf": [
              {
                "const": "as_is",
                "type": "string"
              },
              {
                "const": "existing",
                "type": "string"
              },
              {
                "const": "new",
                "type": "string"
              }
            ]
          },
          "branch_name": {
            "description": "The new branch's name, or the existing branch with `branch: existing`",
            "type": "string"
          },
          "effort": {
            "description": "The effort's name as the agent lists it",
            "type": "string"
          },
          "folder": {
            "description": "The folder the session works in",
            "oneOf": [
              {
                "const": "main_checkout",
                "type": "string"
              },
              {
                "const": "worktree",
                "type": "string"
              }
            ]
          },
          "model": {
            "description": "The model's name as the agent lists it",
            "type": "string"
          },
          "prompt": {
            "type": "string"
          },
          "repository": {
            "description": "The repository's directory name",
            "type": "string"
          },
          "review": {
            "description": "When the session's commits are reviewed",
            "oneOf": [
              {
                "const": "none",
                "type": "string"
              },
              {
                "const": "each_unit",
                "type": "string"
              },
              {
                "const": "at_end",
                "type": "string"
              }
            ]
          },
          "title": {
            "description": "A short title for the child session",
            "type": "string"
          }
        },
        "required": [
          "repository",
          "prompt",
          "title"
        ],
        "type": "object"
      },
      "minItems": 1,
      "type": "array"
    }
  },
  "required": [
    "children"
  ],
  "type": "object"
}
````

## send_to_child

Offered to: orchestrator. It loads at the start.

Description:

````text
sends a follow-up prompt to a child; it is queued while the child is mid-turn unless a gate or question is open. Prompts still queued when the child's turn was cancelled are held until you or the user prompt it again; then they go out first, oldest first, and this prompt after them (use cancel_child to drop them instead). At a gate the child waits at, decision "approve" approves it, with the prompt after the approval when given, and "changes" asks for the changes the prompt names; a child that asks a question is answered by a prompt without a decision.
````

Input schema:

````json
{
  "properties": {
    "decision": {
      "enum": [
        "approve",
        "changes"
      ],
      "type": "string"
    },
    "prompt": {
      "type": "string"
    },
    "session_id": {
      "type": "string"
    }
  },
  "required": [
    "session_id"
  ],
  "type": "object"
}
````

## list_children

Offered to: orchestrator. It loads at the start.

Description:

````text
lists your children with their title, repository, session id and status and, for a child that has them, its workflow step and the gate or question it waits at.
````

Input schema:

````json
{
  "properties": {},
  "type": "object"
}
````

## cancel_child

Offered to: orchestrator. It loads at the start.

Description:

````text
stops a child's current turn; its result then reaches you as a child result marked cancelled. It also drops every prompt you sent the child that has not gone out yet, whether the child is in a turn or idle, and says how many it dropped: call it before you change course with a child that may still hold stale prompts.
````

Input schema:

````json
{
  "properties": {
    "session_id": {
      "type": "string"
    }
  },
  "required": [
    "session_id"
  ],
  "type": "object"
}
````

## get_child_result

Offered to: orchestrator. It loads at the start.

Description:

````text
returns a child's last final message and its status and, when it has them, its workflow step and the gate or question it waits at.
````

Input schema:

````json
{
  "properties": {
    "session_id": {
      "type": "string"
    }
  },
  "required": [
    "session_id"
  ],
  "type": "object"
}
````

## configure_children

Offered to: orchestrator. It loads at the start.

Description:

````text
proposes new settings for running children, one entry per child. The proposal is shown to the user for approval; end your turn after calling it. You are woken with what was approved per child, or with the rejection and the user's note. Settings you leave out stay as the child has them. A change for a child in a turn applies when that turn ends. A backend change starts a new agent that remembers nothing of the child's conversation: send it what it needs with send_to_child afterwards.

Backends you may suggest: claude.
````

Input schema:

````json
{
  "properties": {
    "children": {
      "items": {
        "properties": {
          "backend": {
            "description": "A backend name from Partitur's configuration; a suggestion the user can change",
            "type": "string"
          },
          "effort": {
            "description": "The effort's name as the agent lists it",
            "type": "string"
          },
          "model": {
            "description": "The model's name as the agent lists it",
            "type": "string"
          },
          "review": {
            "description": "When the session's commits are reviewed",
            "oneOf": [
              {
                "const": "none",
                "type": "string"
              },
              {
                "const": "each_unit",
                "type": "string"
              },
              {
                "const": "at_end",
                "type": "string"
              }
            ]
          },
          "session_id": {
            "description": "The child's session id",
            "type": "string"
          }
        },
        "required": [
          "session_id"
        ],
        "type": "object"
      },
      "minItems": 1,
      "type": "array"
    }
  },
  "required": [
    "children"
  ],
  "type": "object"
}
````

## superpowers_v7_start_session

Offered to: plain, orchestrator, child.

Description:

````text
call when you start a superpowers workflow on a topic; a call after a finished workflow starts a new one.
````

Input schema:

````json
{
  "properties": {
    "topic": {
      "type": "string"
    }
  },
  "required": [
    "topic"
  ],
  "type": "object"
}
````

## superpowers_v7_start_brainstorming

Offered to: plain, orchestrator, child.

Description:

````text
call when the brainstorming skill starts.
````

Input schema:

````json
{
  "properties": {},
  "type": "object"
}
````

## superpowers_v7_request_design_approval

Offered to: plain, orchestrator, child.

Description:

````text
call when the design document is written; path is relative to your working folder. End your turn after calling it and wait for the user's decision.
````

Input schema:

````json
{
  "properties": {
    "path": {
      "description": "The design document, relative to your working folder",
      "type": "string"
    }
  },
  "required": [
    "path"
  ],
  "type": "object"
}
````

## superpowers_v7_start_writing_plan

Offered to: plain, orchestrator, child.

Description:

````text
call when the writing-plans skill starts.
````

Input schema:

````json
{
  "properties": {},
  "type": "object"
}
````

## superpowers_v7_request_plan_approval

Offered to: plain, orchestrator, child.

Description:

````text
call when the plan is written; path is relative to your working folder, tasks lists the plan's numbered tasks and checkpoints the task numbers after which you stop for the user. End your turn after calling it and wait for the user's decision.
````

Input schema:

````json
{
  "properties": {
    "checkpoints": {
      "description": "The task numbers after which you stop for the user",
      "items": {
        "type": "integer"
      },
      "type": "array"
    },
    "path": {
      "description": "The plan document, relative to your working folder",
      "type": "string"
    },
    "tasks": {
      "items": {
        "properties": {
          "files": {
            "items": {
              "type": "string"
            },
            "type": "array"
          },
          "n": {
            "description": "The task's number in the plan",
            "minimum": 1,
            "type": "integer"
          },
          "title": {
            "type": "string"
          }
        },
        "required": [
          "n",
          "title",
          "files"
        ],
        "type": "object"
      },
      "type": "array"
    }
  },
  "required": [
    "path",
    "tasks",
    "checkpoints"
  ],
  "type": "object"
}
````

## superpowers_v7_start_execution

Offered to: plain, orchestrator, child.

Description:

````text
call when execution of the approved plan starts; mode is "subagent" or "inline".
````

Input schema:

````json
{
  "properties": {
    "mode": {
      "enum": [
        "subagent",
        "inline"
      ],
      "type": "string"
    }
  },
  "required": [
    "mode"
  ],
  "type": "object"
}
````

## superpowers_v7_start_task

Offered to: plain, orchestrator, child.

Description:

````text
call when task n of the plan starts.
````

Input schema:

````json
{
  "properties": {
    "n": {
      "description": "The task's number in the plan",
      "minimum": 1,
      "type": "integer"
    },
    "note": {
      "description": "A short remark",
      "type": "string"
    }
  },
  "required": [
    "n"
  ],
  "type": "object"
}
````

## superpowers_v7_write_failing_test

Offered to: plain, orchestrator, child.

Description:

````text
call after writing the failing test of task n (TDD red).
````

Input schema:

````json
{
  "properties": {
    "n": {
      "description": "The task's number in the plan",
      "minimum": 1,
      "type": "integer"
    },
    "note": {
      "description": "A short remark",
      "type": "string"
    }
  },
  "required": [
    "n"
  ],
  "type": "object"
}
````

## superpowers_v7_make_test_pass

Offered to: plain, orchestrator, child.

Description:

````text
call when the test of task n passes (TDD green).
````

Input schema:

````json
{
  "properties": {
    "n": {
      "description": "The task's number in the plan",
      "minimum": 1,
      "type": "integer"
    },
    "note": {
      "description": "A short remark",
      "type": "string"
    }
  },
  "required": [
    "n"
  ],
  "type": "object"
}
````

## superpowers_v7_start_refactoring

Offered to: plain, orchestrator, child.

Description:

````text
call when the refactoring of task n starts.
````

Input schema:

````json
{
  "properties": {
    "n": {
      "description": "The task's number in the plan",
      "minimum": 1,
      "type": "integer"
    },
    "note": {
      "description": "A short remark",
      "type": "string"
    }
  },
  "required": [
    "n"
  ],
  "type": "object"
}
````

## superpowers_v7_finish_task

Offered to: plain, orchestrator, child.

Description:

````text
call when task n is done.
````

Input schema:

````json
{
  "properties": {
    "n": {
      "description": "The task's number in the plan",
      "minimum": 1,
      "type": "integer"
    },
    "note": {
      "description": "A short remark",
      "type": "string"
    }
  },
  "required": [
    "n"
  ],
  "type": "object"
}
````

## superpowers_v7_reach_checkpoint

Offered to: plain, orchestrator, child.

Description:

````text
call at a checkpoint of the plan, after task after_task; then stop, summarise your progress for the user and end your turn.
````

Input schema:

````json
{
  "properties": {
    "after_task": {
      "description": "The task the checkpoint follows",
      "minimum": 1,
      "type": "integer"
    }
  },
  "required": [
    "after_task"
  ],
  "type": "object"
}
````

## superpowers_v7_start_finishing_branch

Offered to: plain, orchestrator, child.

Description:

````text
call when the finishing-a-development-branch skill starts.
````

Input schema:

````json
{
  "properties": {},
  "type": "object"
}
````

## superpowers_v7_finish_session

Offered to: plain, orchestrator, child.

Description:

````text
call when the workflow ends; outcome is "merged", "pr_opened", "kept" or "discarded".
````

Input schema:

````json
{
  "properties": {
    "outcome": {
      "enum": [
        "merged",
        "pr_opened",
        "kept",
        "discarded"
      ],
      "type": "string"
    }
  },
  "required": [
    "outcome"
  ],
  "type": "object"
}
````

## bmad_v6_12_start_workflow

Offered to: plain, orchestrator, child.

Description:

````text
call when a BMAD workflow starts in this session; kind names the workflow, persona the BMAD agent running it, story and epic what it works on.
````

Input schema:

````json
{
  "properties": {
    "epic": {
      "description": "The epic the workflow works on",
      "type": "string"
    },
    "kind": {
      "enum": [
        "brief",
        "prfaq",
        "prd",
        "ux",
        "architecture",
        "epics_and_stories",
        "sprint_planning",
        "spec",
        "build",
        "code_review",
        "retrospective"
      ],
      "type": "string"
    },
    "persona": {
      "description": "The BMAD agent running the workflow, such as \"Amelia · dev\"",
      "type": "string"
    },
    "story": {
      "description": "The story the workflow works on, such as \"1.2\"",
      "type": "string"
    }
  },
  "required": [
    "kind"
  ],
  "type": "object"
}
````

## bmad_v6_12_request_document_approval

Offered to: plain, orchestrator, child.

Description:

````text
call when a planning document or a spec is written and BMAD asks for its approval; path is relative to your working folder. End your turn after calling it and wait for the user's decision.
````

Input schema:

````json
{
  "properties": {
    "doc": {
      "enum": [
        "brief",
        "prfaq",
        "prd",
        "ux",
        "architecture",
        "spec"
      ],
      "type": "string"
    },
    "path": {
      "description": "The file, relative to your working folder",
      "type": "string"
    }
  },
  "required": [
    "doc",
    "path"
  ],
  "type": "object"
}
````

## bmad_v6_12_request_story_order_approval

Offered to: plain, orchestrator, child.

Description:

````text
call when the epics and stories are written and BMAD asks to approve the story order; stories lists them in their order. End your turn after calling it and wait for the user's decision.
````

Input schema:

````json
{
  "properties": {
    "path": {
      "description": "The file, relative to your working folder",
      "type": "string"
    },
    "stories": {
      "description": "The stories, in their order",
      "items": {
        "properties": {
          "id": {
            "description": "The story's id, such as \"1.2\"",
            "type": "string"
          },
          "title": {
            "type": "string"
          }
        },
        "required": [
          "id",
          "title"
        ],
        "type": "object"
      },
      "type": "array"
    }
  },
  "required": [
    "path",
    "stories"
  ],
  "type": "object"
}
````

## bmad_v6_12_request_readiness_decision

Offered to: plain, orchestrator, child.

Description:

````text
call when sprint planning's readiness check has its verdict; path is the readiness report. End your turn after calling it and wait for the user's decision.
````

Input schema:

````json
{
  "properties": {
    "path": {
      "description": "The file, relative to your working folder",
      "type": "string"
    },
    "verdict": {
      "enum": [
        "pass",
        "concerns",
        "fail"
      ],
      "type": "string"
    }
  },
  "required": [
    "verdict",
    "path"
  ],
  "type": "object"
}
````

## bmad_v6_12_request_build_plan_approval

Offered to: plain, orchestrator, child.

Description:

````text
call when the plan for building a story is written and BMAD asks for its approval. End your turn after calling it and wait for the user's decision.
````

Input schema:

````json
{
  "properties": {
    "path": {
      "description": "The file, relative to your working folder",
      "type": "string"
    },
    "story": {
      "description": "The story built",
      "type": "string"
    }
  },
  "required": [
    "story",
    "path"
  ],
  "type": "object"
}
````

## bmad_v6_12_request_build_review

Offered to: plain, orchestrator, child.

Description:

````text
call when a story is built, before its pull request is opened; path is the build's summary, if you wrote one. End your turn after calling it and wait for the user's decision.
````

Input schema:

````json
{
  "properties": {
    "path": {
      "description": "The file, relative to your working folder",
      "type": "string"
    },
    "story": {
      "description": "The story built",
      "type": "string"
    }
  },
  "required": [
    "story"
  ],
  "type": "object"
}
````

## bmad_v6_12_request_review_verdict

Offered to: plain, orchestrator, child.

Description:

````text
call when the code review of a story has its verdict; path is the review. End your turn after calling it and wait for the user's decision.
````

Input schema:

````json
{
  "properties": {
    "path": {
      "description": "The file, relative to your working folder",
      "type": "string"
    },
    "story": {
      "description": "The story reviewed",
      "type": "string"
    },
    "verdict": {
      "enum": [
        "approved",
        "changes_requested"
      ],
      "type": "string"
    }
  },
  "required": [
    "story",
    "verdict",
    "path"
  ],
  "type": "object"
}
````

## bmad_v6_12_request_retrospective_verdict

Offered to: plain, orchestrator, child.

Description:

````text
call when the retrospective of an epic has its verdict; path is the retrospective. End your turn after calling it and wait for the user's decision.
````

Input schema:

````json
{
  "properties": {
    "epic": {
      "description": "The epic looked back on",
      "type": "string"
    },
    "path": {
      "description": "The file, relative to your working folder",
      "type": "string"
    },
    "verdict": {
      "enum": [
        "accepted",
        "accepted_with_open_items",
        "rejected"
      ],
      "type": "string"
    }
  },
  "required": [
    "epic",
    "verdict",
    "path"
  ],
  "type": "object"
}
````

## bmad_v6_12_finish_workflow

Offered to: plain, orchestrator, child.

Description:

````text
call when the BMAD workflow of this session ends; outcome says how, in a few words.
````

Input schema:

````json
{
  "properties": {
    "outcome": {
      "description": "How the workflow ended, in a few words",
      "type": "string"
    }
  },
  "type": "object"
}
````

## bmad_v6_12_start_run

Offered to: orchestrator.

Description:

````text
call as an orchestrator when a BMAD run starts; topic says what it is about, path is single for one change, epic for one epic or project for a whole project.
````

Input schema:

````json
{
  "properties": {
    "path": {
      "enum": [
        "single",
        "epic",
        "project"
      ],
      "type": "string"
    },
    "topic": {
      "description": "What the run is about",
      "type": "string"
    }
  },
  "required": [
    "topic",
    "path"
  ],
  "type": "object"
}
````

## bmad_v6_12_start_planning

Offered to: orchestrator.

Description:

````text
call as an orchestrator when the run starts on a planning document; persona names the BMAD agent writing it.
````

Input schema:

````json
{
  "properties": {
    "doc": {
      "enum": [
        "brief",
        "prfaq",
        "prd",
        "ux",
        "architecture"
      ],
      "type": "string"
    },
    "persona": {
      "description": "The BMAD agent, such as \"Amelia · dev\"",
      "type": "string"
    }
  },
  "required": [
    "doc"
  ],
  "type": "object"
}
````

## bmad_v6_12_plan_stories

Offered to: orchestrator.

Description:

````text
call as an orchestrator once the run's epics and stories are planned, with every epic and its stories in their order.
````

Input schema:

````json
{
  "properties": {
    "epics": {
      "description": "The epics, in their order",
      "items": {
        "properties": {
          "id": {
            "description": "The epic's id, such as \"1\"",
            "type": "string"
          },
          "stories": {
            "description": "The stories, in their order",
            "items": {
              "properties": {
                "id": {
                  "description": "The story's id, such as \"1.2\"",
                  "type": "string"
                },
                "title": {
                  "type": "string"
                }
              },
              "required": [
                "id",
                "title"
              ],
              "type": "object"
            },
            "type": "array"
          },
          "title": {
            "type": "string"
          }
        },
        "required": [
          "id",
          "title",
          "stories"
        ],
        "type": "object"
      },
      "type": "array"
    }
  },
  "required": [
    "epics"
  ],
  "type": "object"
}
````

## bmad_v6_12_start_sprint_planning

Offered to: orchestrator.

Description:

````text
call as an orchestrator when the run's sprint planning starts.
````

Input schema:

````json
{
  "properties": {
    "persona": {
      "description": "The BMAD agent, such as \"Amelia · dev\"",
      "type": "string"
    }
  },
  "type": "object"
}
````

## bmad_v6_12_start_epic

Offered to: orchestrator.

Description:

````text
call as an orchestrator when the run starts on an epic.
````

Input schema:

````json
{
  "properties": {
    "id": {
      "description": "The epic's id",
      "type": "string"
    }
  },
  "required": [
    "id"
  ],
  "type": "object"
}
````

## bmad_v6_12_start_story

Offered to: orchestrator.

Description:

````text
call as an orchestrator when the build of a story starts; path is the story's file, relative to your working folder.
````

Input schema:

````json
{
  "properties": {
    "id": {
      "description": "The story's id, such as \"1.2\"",
      "type": "string"
    },
    "path": {
      "description": "The file, relative to your working folder",
      "type": "string"
    },
    "persona": {
      "description": "The BMAD agent, such as \"Amelia · dev\"",
      "type": "string"
    }
  },
  "required": [
    "id"
  ],
  "type": "object"
}
````

## bmad_v6_12_start_story_review

Offered to: orchestrator.

Description:

````text
call as an orchestrator when the code review of a story starts.
````

Input schema:

````json
{
  "properties": {
    "id": {
      "description": "The story's id",
      "type": "string"
    },
    "persona": {
      "description": "The BMAD agent, such as \"Amelia · dev\"",
      "type": "string"
    }
  },
  "required": [
    "id"
  ],
  "type": "object"
}
````

## bmad_v6_12_finish_story

Offered to: orchestrator.

Description:

````text
call as an orchestrator when a story's review ends; outcome is done, or changes_requested when it goes back to its build.
````

Input schema:

````json
{
  "properties": {
    "id": {
      "description": "The story's id",
      "type": "string"
    },
    "outcome": {
      "enum": [
        "done",
        "changes_requested"
      ],
      "type": "string"
    }
  },
  "required": [
    "id",
    "outcome"
  ],
  "type": "object"
}
````

## bmad_v6_12_start_retrospective

Offered to: orchestrator.

Description:

````text
call as an orchestrator when the retrospective of an epic starts.
````

Input schema:

````json
{
  "properties": {
    "epic": {
      "description": "The epic looked back on",
      "type": "string"
    },
    "persona": {
      "description": "The BMAD agent, such as \"Amelia · dev\"",
      "type": "string"
    }
  },
  "required": [
    "epic"
  ],
  "type": "object"
}
````

## bmad_v6_12_finish_run

Offered to: orchestrator.

Description:

````text
call as an orchestrator when the BMAD run ends; outcome is completed or abandoned.
````

Input schema:

````json
{
  "properties": {
    "outcome": {
      "enum": [
        "completed",
        "abandoned"
      ],
      "type": "string"
    }
  },
  "required": [
    "outcome"
  ],
  "type": "object"
}
````

## list_sessions

Offered to: plain, orchestrator, child.

Description:

````text
lists this project's sessions, archived ones included, with their title, repository, session id and status. Use it to find a session to pick up from or learn from.
````

Input schema:

````json
{
  "properties": {},
  "type": "object"
}
````

## read_session

Offered to: plain, orchestrator, child.

Description:

````text
returns a session's conversation as text, a page at a time: the user's prompts, the agent's messages and one line per tool call. Without page it returns the last page; each page names the one before it.
````

Input schema:

````json
{
  "properties": {
    "page": {
      "minimum": 1,
      "type": "integer"
    },
    "session_id": {
      "type": "string"
    }
  },
  "required": [
    "session_id"
  ],
  "type": "object"
}
````

## rename_session

Offered to: plain, orchestrator.

Description, for plain:

````text
renames this session. The title replaces any earlier one, also one the user typed.
````

Description, for orchestrator:

````text
renames this session, or the child session_id. The title replaces any earlier one, also one the user typed: list_children marks such a title "set by you", so weigh it against a child's proposal before you replace it.
````

Input schema, for plain:

````json
{
  "properties": {
    "title": {
      "type": "string"
    }
  },
  "required": [
    "title"
  ],
  "type": "object"
}
````

Input schema, for orchestrator:

````json
{
  "properties": {
    "session_id": {
      "type": "string"
    },
    "title": {
      "type": "string"
    }
  },
  "required": [
    "title"
  ],
  "type": "object"
}
````

## show_svg

Offered to: plain, orchestrator, child.

Description:

````text
shows the user an SVG you drew, in a viewer over Partitur's window, on a white background in both themes; pass one complete SVG document of at most 2 MB. The call returns at once and nothing comes back from the drawing.
````

Input schema:

````json
{
  "properties": {
    "svg": {
      "type": "string"
    }
  },
  "required": [
    "svg"
  ],
  "type": "object"
}
````

## show_html

Offered to: plain, orchestrator, child.

Description:

````text
shows the user an HTML page you wrote, in a viewer over Partitur's window; pass one complete, self-contained HTML document of at most 2 MB. Inline scripts and styles and data: images and fonts work; nothing loads from the network. Style it for light and dark with the prefers-color-scheme media query, which follows the user's desktop. The call returns at once and nothing comes back from the page.
````

Input schema:

````json
{
  "properties": {
    "html": {
      "type": "string"
    }
  },
  "required": [
    "html"
  ],
  "type": "object"
}
````

## show_image

Offered to: plain, orchestrator, child.

Description:

````text
shows the user a picture file, in a viewer over Partitur's window; pass the path of a PNG, JPEG, GIF or WebP file of at most 50 MB, absolute or relative to your working folder. Partitur keeps a copy, so you may change or delete the file afterwards. Nothing comes back from the picture.
````

Input schema:

````json
{
  "properties": {
    "path": {
      "description": "The path of the picture file, absolute or relative to your working folder",
      "type": "string"
    }
  },
  "required": [
    "path"
  ],
  "type": "object"
}
````

## ask_user

Offered to: plain, orchestrator, child.

Description:

````text
asks the user to choose between 2 to 6 named options; the user picks one or answers in their own words. End your turn after calling it: the answer arrives as your next prompt.
````

Input schema:

````json
{
  "properties": {
    "options": {
      "items": {
        "properties": {
          "description": {
            "description": "A longer explanation of the choice",
            "type": "string"
          },
          "label": {
            "description": "The choice, which is also the answer when picked",
            "type": "string"
          }
        },
        "required": [
          "label"
        ],
        "type": "object"
      },
      "maxItems": 6,
      "minItems": 2,
      "type": "array"
    },
    "question": {
      "type": "string"
    }
  },
  "required": [
    "question",
    "options"
  ],
  "type": "object"
}
````

## propose_session

Offered to: plain.

Description:

````text
proposes one new session in this project for work that should run on its own, such as a hand-off. The user approves it on a card before it starts; end your turn after calling it. You are woken with its session id, or with the rejection and the user's note. repository defaults to yours; base suggests the branch a new branch starts from. Settings you leave out follow your own; the user can change every one on the card.

Backends you may suggest: claude.
````

Input schema:

````json
{
  "properties": {
    "backend": {
      "description": "A backend name from Partitur's configuration; a suggestion the user can change",
      "type": "string"
    },
    "base": {
      "description": "A local branch a new branch starts from",
      "type": "string"
    },
    "branch": {
      "description": "Which branch the session works on",
      "oneOf": [
        {
          "const": "as_is",
          "type": "string"
        },
        {
          "const": "existing",
          "type": "string"
        },
        {
          "const": "new",
          "type": "string"
        }
      ]
    },
    "branch_name": {
      "description": "The new branch's name, or the existing branch with `branch: existing`",
      "type": "string"
    },
    "effort": {
      "description": "The effort's name as the agent lists it",
      "type": "string"
    },
    "folder": {
      "description": "The folder the session works in",
      "oneOf": [
        {
          "const": "main_checkout",
          "type": "string"
        },
        {
          "const": "worktree",
          "type": "string"
        }
      ]
    },
    "model": {
      "description": "The model's name as the agent lists it",
      "type": "string"
    },
    "prompt": {
      "type": "string"
    },
    "repository": {
      "description": "The repository's directory name; defaults to yours",
      "type": "string"
    },
    "review": {
      "description": "When the session's commits are reviewed",
      "oneOf": [
        {
          "const": "none",
          "type": "string"
        },
        {
          "const": "each_unit",
          "type": "string"
        },
        {
          "const": "at_end",
          "type": "string"
        }
      ]
    },
    "title": {
      "description": "A short title for the new session",
      "type": "string"
    }
  },
  "required": [
    "prompt"
  ],
  "type": "object"
}
````

## request_review

Offered to: plain, child.

Description:

````text
asks the user to review the commits you made since the last review; call it right after committing, with a one-paragraph summary of what they do. End your turn after calling it: the user's decision arrives as your next prompt.
````

Input schema:

````json
{
  "properties": {
    "summary": {
      "description": "One paragraph on what the commits do",
      "type": "string"
    }
  },
  "required": [
    "summary"
  ],
  "type": "object"
}
````

## report_workspace

Offered to: plain, child.

Description:

````text
tells Partitur about a branch you created or switched to, or a worktree you added; call it right after the git command, with the worktree's path when you added one. Partitur checks it against git and records it.
````

Input schema:

````json
{
  "properties": {
    "branch": {
      "description": "The branch you created or switched to",
      "type": "string"
    },
    "repository": {
      "description": "The repository's directory name; defaults to yours",
      "type": "string"
    },
    "worktree": {
      "description": "The path of a worktree you added",
      "type": "string"
    }
  },
  "required": [
    "branch"
  ],
  "type": "object"
}
````

## propose_title

Offered to: child.

Description:

````text
proposes a new title for this session to your orchestrator, which decides. Call it when your work drifted from your title.
````

Input schema:

````json
{
  "properties": {
    "title": {
      "type": "string"
    }
  },
  "required": [
    "title"
  ],
  "type": "object"
}
````
