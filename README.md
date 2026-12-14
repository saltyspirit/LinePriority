# LinePriority

LinePriority orders open Linear issues within one project. The person or agent that creates an issue sets its priority and records its prerequisites. The Rust CLI uses those decisions to put blockers first. It needs no model, database or background service.

Preview the changes before writing to Linear. A cycle or an unreadable dependency must stop the update. Never change deadlines, workflow states or other projects to make the order fit.
