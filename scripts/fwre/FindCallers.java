import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.*;
import ghidra.program.model.address.Address;

public class FindCallers extends GhidraScript {
    @Override
    public void run() throws Exception {
        Address target = currentProgram.getAddressFactory().getDefaultAddressSpace().getAddress(0x08002e20);
        Listing listing = currentProgram.getListing();
        InstructionIterator iter = listing.getInstructions(true);
        while (iter.hasNext()) {
            Instruction instr = iter.next();
            for (Address flow : instr.getFlows()) {
                if (flow.equals(target)) {
                    println(String.format("Caller of 0x08002e20 at 0x%08X: %s", 
                        instr.getAddress().getOffset(), instr.toString()));
                }
            }
        }
    }
}
